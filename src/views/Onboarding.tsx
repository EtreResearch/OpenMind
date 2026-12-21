import { useEffect, useState } from "react";
import type { AppContext } from "../App";
import { api, errorText, type AppInfo } from "../api";
import { Icon, Mark } from "../components/Icon";
import ModelManager from "../components/ModelManager";
import { bytes } from "../util";

const STEPS = ["Welcome", "Speech models", "Audio", "AI summaries"];

export default function Onboarding({ ctx }: { ctx: AppContext }) {
  const [step, setStep] = useState(0);
  const [info, setInfo] = useState<AppInfo | null>(null);
  const [devices, setDevices] = useState<string[]>([]);
  const [downloading, setDownloading] = useState(false);
  const [llmStatus, setLlmStatus] = useState<"idle" | "checking" | "ok" | "missing">("idle");
  const [llmModels, setLlmModels] = useState<string[]>([]);
  const s = ctx.settings;

  useEffect(() => {
    api.appInfo().then(setInfo);
    api.listAudioDevices().then(setDevices).catch(() => {});
  }, []);

  const recommended = ctx.models.filter((m) => m.recommended);
  const missing = recommended.filter((m) => !m.installed);
  const totalSize = missing.reduce((n, m) => n + m.download_size, 0);

  const downloadRecommended = async () => {
    setDownloading(true);
    try {
      // Small models first so diarization is ready early; failures are reported per model.
      for (const m of [...missing].sort((a, b) => a.download_size - b.download_size)) {
        try {
          await api.downloadModel(m.id);
        } catch (e) {
          ctx.toast(`${m.name}: ${errorText(e)}`, "error");
        }
        await ctx.reloadModels();
      }
    } finally {
      setDownloading(false);
    }
  };

  const checkLlm = async () => {
    setLlmStatus("checking");
    try {
      const list = await api.llmModels(s.llm.base_url, s.llm.api_key);
      setLlmModels(list);
      setLlmStatus("ok");
      if (list.length > 0 && !list.includes(s.llm.model)) {
        await ctx.saveSettings({ ...s, llm: { ...s.llm, model: list[0] } });
      }
    } catch {
      setLlmStatus("missing");
    }
  };

  useEffect(() => {
    if (step === 3 && llmStatus === "idle") checkLlm();
  });

  const finish = () => ctx.saveSettings({ ...s, onboarded: true });

  return (
    <div className="onboarding">
      <div className="onboarding-card">
        <div className="stepper" aria-label={`Step ${step + 1} of ${STEPS.length}: ${STEPS[step]}`}>
          <span>
            Step {step + 1} of {STEPS.length} · {STEPS[step]}
          </span>
          <div className="progress">
            <div style={{ width: `${((step + 1) / STEPS.length) * 100}%` }} />
          </div>
        </div>

        {step === 0 && (
          <div className="step">
            <Mark size={28} />
            <h1>Welcome to OpenMind</h1>
            <p>
              OpenMind records your meetings, transcribes them with the most accurate open speech models, works out who
              said what, and writes summaries with action items.
            </p>
            <ul className="points">
              <li>
                <Icon name="shield" />
                <span>Everything runs on this computer. Audio and transcripts never leave it.</span>
              </li>
              <li>
                <Icon name="mic" />
                <span>A live transcript while you talk, then a high-accuracy transcript when the meeting ends.</span>
              </li>
              <li>
                <Icon name="search" />
                <span>Search every meeting and export to Markdown, Word, subtitles and more.</span>
              </li>
            </ul>
            <p className="small muted">Recording laws vary. Let participants know when you record a conversation.</p>
          </div>
        )}

        {step === 1 && (
          <div className="step">
            <h2>Download speech models</h2>
            <p>
              The recommended set is NVIDIA Parakeet TDT 0.6B (top accuracy for English) plus voice-activity and speaker
              models. For other languages, add Whisper or Parakeet v3 below.
            </p>
            {missing.length > 0 ? (
              <div>
                <button className="btn primary" onClick={downloadRecommended} disabled={downloading}>
                  <Icon name="download" />
                  {downloading ? "Downloading…" : `Download the recommended set (${bytes(totalSize)})`}
                </button>
              </div>
            ) : (
              <p className="ok-line">
                <Icon name="check" /> The recommended models are installed.
              </p>
            )}
            <div className="scroll-box">
              <ModelManager ctx={ctx} />
            </div>
          </div>
        )}

        {step === 2 && (
          <div className="step">
            <h2>Audio</h2>
            <label className="field">
              <span className="field-label">Microphone</span>
              <select
                value={s.mic_device ?? ""}
                onChange={(e) => ctx.saveSettings({ ...s, mic_device: e.target.value || null })}
              >
                <option value="">System default</option>
                {devices.map((d) => (
                  <option key={d}>{d}</option>
                ))}
              </select>
            </label>
            <label className="switch-field">
              <input
                type="checkbox"
                role="switch"
                className="switch"
                checked={s.capture_system_audio}
                disabled={info ? !info.system_audio_supported : false}
                onChange={(e) => ctx.saveSettings({ ...s, capture_system_audio: e.target.checked })}
              />
              <span>
                <span className="field-label">Also record system audio</span>
                <span className="field-hint">
                  Captures the other participants from Zoom, Teams, Meet and others, even with headphones.
                </span>
              </span>
            </label>
            {info?.platform === "macos" && (
              <p className="muted small">
                macOS asks for <strong>Microphone</strong> and <strong>System Audio Recording</strong> permission the first
                time you record. System audio needs macOS 14.6 or newer.
              </p>
            )}
            {info?.platform === "windows" && (
              <p className="muted small">
                If Windows blocks the microphone, enable it in Settings → Privacy &amp; security → Microphone → “Let
                desktop apps access your microphone”.
              </p>
            )}
          </div>
        )}

        {step === 3 && (
          <div className="step">
            <h2>AI summaries (optional)</h2>
            <p>
              Summaries, action items and chat use a local language model through any OpenAI-compatible server. The
              easiest option is <strong>Ollama</strong>.
            </p>
            {llmStatus === "checking" && <p className="muted">Looking for a server at {s.llm.base_url}…</p>}
            {llmStatus === "ok" && (
              <p className="ok-line">
                <Icon name="check" /> Found a server with {llmModels.length} model{llmModels.length === 1 ? "" : "s"}
                {llmModels.length > 0 && ` (using ${llmModels.includes(s.llm.model) ? s.llm.model : llmModels[0]})`}.
              </p>
            )}
            {llmStatus === "missing" && (
              <div className="notice" style={{ display: "block" }}>
                <p>No server found at {s.llm.base_url}. To turn on summaries:</p>
                <ol>
                  <li>
                    Install Ollama from <code>ollama.com</code>.
                  </li>
                  <li>
                    Run <code>ollama pull llama3.2:3b</code> (or <code>qwen3:8b</code> for better quality on 16 GB+).
                  </li>
                  <li>
                    <button className="btn small" onClick={checkLlm}>
                      Check again
                    </button>
                  </li>
                </ol>
                <p className="muted small">You can also do this later in Settings → Summaries.</p>
              </div>
            )}
          </div>
        )}

        <footer className="onboarding-footer">
          {step > 0 ? (
            <button className="btn" onClick={() => setStep(step - 1)}>
              Back
            </button>
          ) : (
            <span />
          )}
          {step < STEPS.length - 1 ? (
            <button
              className="btn primary"
              onClick={() => setStep(step + 1)}
              disabled={step === 1 && downloading}
            >
              {step === 1 && missing.length > 0 && !downloading ? "Skip for now" : "Continue"}
            </button>
          ) : (
            <button className="btn primary" onClick={finish}>
              Start using OpenMind
            </button>
          )}
        </footer>
      </div>
    </div>
  );
}
