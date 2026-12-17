#!/usr/bin/env python3
"""Export NVIDIA Parakeet Unified EN 0.6B (or another NeMo RNNT/TDT model) for OpenMind.

NVIDIA publishes this model only as a NeMo checkpoint. OpenMind runs transducer models through
sherpa-onnx, which needs three ONNX graphs (encoder, decoder, joiner) plus tokens.txt. This script
produces them, adds the metadata sherpa-onnx reads, and quantises them to int8 (about 4x smaller and
faster on CPU, with a negligible accuracy cost for Parakeet).

Then open OpenMind → Settings → Models → "Parakeet Unified EN 0.6B" → Import… and pick the output
folder.

Requirements (a GPU is not needed; export takes a few minutes and ~8 GB of RAM):

    python -m venv .venv && source .venv/bin/activate
    pip install "nemo_toolkit[asr]" onnx onnxruntime

Usage:

    python scripts/export_parakeet_unified_onnx.py                       # downloads from Hugging Face
    python scripts/export_parakeet_unified_onnx.py --nemo path/to/model.nemo
    python scripts/export_parakeet_unified_onnx.py --model nvidia/parakeet-tdt-0.6b-v3 --out v3

The model is licensed under the NVIDIA Open Model License; check it before redistributing exports.
"""

from __future__ import annotations

import argparse
import os
import shutil
import tempfile
from pathlib import Path

DEFAULT_MODEL = "nvidia/parakeet-unified-en-0.6b"


def parse_args() -> argparse.Namespace:
    p = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    src = p.add_mutually_exclusive_group()
    src.add_argument("--model", default=DEFAULT_MODEL, help=f"Hugging Face model id (default {DEFAULT_MODEL})")
    src.add_argument("--nemo", type=Path, help="local .nemo checkpoint instead of downloading")
    p.add_argument("--out", type=Path, default=Path("parakeet-unified-en-0.6b-onnx"), help="output folder")
    p.add_argument("--keep-fp32", action="store_true", help="also keep the full-precision graphs")
    return p.parse_args()


def load_model(args: argparse.Namespace):
    import nemo.collections.asr as nemo_asr

    if args.nemo:
        model = nemo_asr.models.ASRModel.restore_from(str(args.nemo), map_location="cpu")
    else:
        model = nemo_asr.models.ASRModel.from_pretrained(args.model, map_location="cpu")
    model.eval()

    # Unified / cache-aware models can run with limited look-ahead for streaming. OpenMind's final
    # pass is offline, so export with full attention context for the best accuracy.
    encoder = model.encoder
    if hasattr(encoder, "set_default_att_context_size"):
        try:
            encoder.set_default_att_context_size([-1, -1])
            print("Using full (offline) attention context.")
        except Exception as e:  # older NeMo versions or non-cache-aware encoders
            print(f"Could not set attention context ({e}); exporting the model's default.")
    # Export the RNNT/TDT branch if the model also has a CTC head.
    if hasattr(model, "change_decoding_strategy") and hasattr(model, "cur_decoder"):
        try:
            model.change_decoding_strategy(decoder_type="rnnt")
        except Exception:
            pass
    return model


def write_tokens(model, path: Path) -> int:
    vocab = list(model.joint.vocabulary)
    with path.open("w", encoding="utf-8") as f:
        for i, token in enumerate(vocab):
            f.write(f"{token} {i}\n")
        f.write(f"<blk> {len(vocab)}\n")
    return len(vocab) + 1


def add_meta_data(filename: Path, meta: dict[str, object]) -> None:
    import onnx

    model = onnx.load(str(filename), load_external_data=True)
    while len(model.metadata_props):
        model.metadata_props.pop()
    for key, value in meta.items():
        prop = model.metadata_props.add()
        prop.key = key
        prop.value = str(value)
    # The fp32 encoder of a 0.6B model is over protobuf's 2 GB limit, so weights go to a side file.
    big = sum(t.ByteSize() for t in model.graph.initializer) > 1_800_000_000
    onnx.save(
        model,
        str(filename),
        save_as_external_data=big,
        all_tensors_to_one_file=True,
        location=f"{filename.stem}.weights" if big else None,
    )


def quantize(src: Path, dst: Path) -> None:
    from onnxruntime.quantization import QuantType, quantize_dynamic

    quantize_dynamic(
        model_input=str(src),
        model_output=str(dst),
        op_types_to_quantize=["MatMul"],
        weight_type=QuantType.QInt8,
    )


def main() -> None:
    args = parse_args()
    model = load_model(args)
    args.out.mkdir(parents=True, exist_ok=True)

    with tempfile.TemporaryDirectory() as tmp_dir:
        tmp = Path(tmp_dir)
        vocab_size = write_tokens(model, args.out / "tokens.txt")

        print("Exporting encoder, decoder and joiner…")
        model.encoder.export(str(tmp / "encoder.onnx"))
        model.decoder.export(str(tmp / "decoder.onnx"))
        model.joint.export(str(tmp / "joiner.onnx"))

        cfg = model.cfg
        feat_dim = int(cfg.preprocessor.get("features", 80))
        subsampling = int(cfg.encoder.get("subsampling_factor", 8))
        normalize = cfg.preprocessor.get("normalize", "per_feature")
        meta = {
            "vocab_size": vocab_size - 1,  # without blank, as sherpa-onnx expects
            "normalize_type": "" if normalize in (None, "NA", "none") else normalize,
            "subsampling_factor": subsampling,
            "model_type": "EncDecRNNTBPEModel",
            "version": "2",
            "model_author": "NeMo",
            "url": f"https://huggingface.co/{args.model}" if not args.nemo else str(args.nemo),
            "comment": "Exported for OpenMind; transducer branch only.",
            "feat_dim": feat_dim,
        }
        print(f"Metadata: {meta}")
        add_meta_data(tmp / "encoder.onnx", meta)

        print("Quantising to int8…")
        for part in ("encoder", "decoder", "joiner"):
            quantize(tmp / f"{part}.onnx", args.out / f"{part}.int8.onnx")
            if args.keep_fp32:
                for f in tmp.glob(f"{part}*"):
                    shutil.copy2(f, args.out / f.name)

    lic = args.out / "LICENSE.txt"
    lic.write_text(
        f"Exported from {args.nemo or args.model}.\n"
        "Licensed by NVIDIA under the NVIDIA Open Model License; see the model card for terms.\n",
        encoding="utf-8",
    )

    total = sum(f.stat().st_size for f in args.out.iterdir()) / 1e6
    print(f"\nDone: {args.out.resolve()} ({total:.0f} MB)")
    print("Import it in OpenMind: Settings → Models → Parakeet Unified EN 0.6B → Import…")


if __name__ == "__main__":
    os.environ.setdefault("TOKENIZERS_PARALLELISM", "false")
    main()
