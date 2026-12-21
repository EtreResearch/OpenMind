//! Meeting detection.
//!
//! Three signals, combined by the app:
//! 1. **Microphone in use by another app.** On Windows, the privacy registry says exactly which
//!    executables hold the mic (works for Teams, Zoom, Slack, browsers running Google Meet…).
//!    On macOS, Core Audio reports whether the default input device is running somewhere.
//! 2. **Known in-call processes**, e.g. Zoom's `CptHost` that only exists during a call.
//! 3. **Calendar events** from iCalendar (ICS) feeds, including recurring meetings.

use anyhow::{Context, Result};
use chrono::{DateTime, Duration, Utc};
use serde::Serialize;

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct ActiveCall {
    /// Human-readable app name ("Zoom", "Microsoft Teams", "Browser"…).
    pub app: String,
    /// How we know: "microphone" or "process".
    pub signal: &'static str,
}

/// (process-name substring, display name). Matching is case-insensitive.
const KNOWN_APPS: &[(&str, &str)] = &[
    ("zoom", "Zoom"),
    ("cpthost", "Zoom"),
    ("teams", "Microsoft Teams"),
    ("msteams", "Microsoft Teams"),
    ("webex", "Webex"),
    ("atmgr", "Webex"),
    ("slack", "Slack"),
    ("discord", "Discord"),
    ("facetime", "FaceTime"),
    ("skype", "Skype"),
    ("gotomeeting", "GoTo Meeting"),
    ("ringcentral", "RingCentral"),
    ("bluejeans", "BlueJeans"),
    ("chime", "Amazon Chime"),
    ("jitsi", "Jitsi Meet"),
    ("whatsapp", "WhatsApp"),
    ("telegram", "Telegram"),
    // FaceTime calls run their audio in this macOS daemon.
    ("avconferenced", "FaceTime"),
    ("chrome", "Browser"),
    ("msedge", "Browser"),
    ("edge", "Browser"),
    ("firefox", "Browser"),
    ("safari", "Browser"),
    // Safari captures audio in its "com.apple.WebKit.GPU" process.
    ("webkit", "Browser"),
    ("arc", "Browser"),
    ("brave", "Browser"),
    ("vivaldi", "Browser"),
    ("opera", "Browser"),
];

/// Processes that exist only while a call is in progress.
const IN_CALL_PROCESSES: &[(&str, &str)] = &[("cpthost", "Zoom"), ("atmgr", "Webex")];

pub fn app_display_name(process_or_path: &str) -> Option<&'static str> {
    let lower = process_or_path.to_lowercase();
    let file = lower.rsplit(['\\', '/', '#']).next().unwrap_or(&lower);
    // Match whole words of the file name ("Google Chrome Helper" → "chrome"), so short keys such as
    // "arc" don't match unrelated processes like "searchpartyd".
    let words: Vec<&str> = file.split(|c: char| !c.is_ascii_alphanumeric()).filter(|w| !w.is_empty()).collect();
    KNOWN_APPS
        .iter()
        .find(|(k, _)| words.iter().any(|w| if k.len() < 4 { w == k } else { w.starts_with(k) }))
        .map(|(_, n)| *n)
}

/// Detect calls in progress. Never includes OpenMind itself.
pub fn active_calls() -> Vec<ActiveCall> {
    let mut out: Vec<ActiveCall> = vec![];
    for app in mic_users() {
        let call = ActiveCall { app, signal: "microphone" };
        if !out.contains(&call) {
            out.push(call);
        }
    }
    for name in process_names() {
        if let Some((_, app)) = IN_CALL_PROCESSES.iter().find(|(k, _)| name.starts_with(k)) {
            if !out.iter().any(|c| c.app == *app) {
                out.push(ActiveCall { app: app.to_string(), signal: "process" });
            }
        }
    }
    out
}

/// Lower-cased names of running processes.
fn process_names() -> Vec<String> {
    let Ok(mut sys) = sysinfo::System::new() else { return vec![] };
    sys.refresh_processes(sysinfo::ProcessesToUpdate::All, true);
    sys.processes().values().map(|p| p.name().to_string_lossy().to_lowercase()).collect()
}

/// Apps currently using the microphone (excluding OpenMind).
#[cfg(target_os = "windows")]
pub fn mic_users() -> Vec<String> {
    let mut out: Vec<String> = vec![];
    for name in win::mic_holders().unwrap_or_default() {
        let app = app_display_name(&name)
            .map(String::from)
            .unwrap_or_else(|| name.rsplit('#').next().unwrap_or(&name).trim_end_matches(".exe").to_string());
        if !out.contains(&app) {
            out.push(app);
        }
    }
    out
}

/// Meeting apps holding the microphone right now, other than OpenMind: tells when the call being
/// recorded ends. `None` when this computer cannot say which apps use the microphone.
#[cfg(target_os = "windows")]
pub fn meeting_apps_on_mic() -> Option<Vec<String>> {
    Some(meeting_apps(win::mic_holders()?.iter().map(String::as_str)))
}

#[cfg(target_os = "macos")]
pub fn meeting_apps_on_mic() -> Option<Vec<String>> {
    let me = std::process::id() as i32;
    let pids: Vec<i32> = mac::input_pids()?.into_iter().filter(|p| *p != me).collect();
    if pids.is_empty() {
        return Some(vec![]);
    }
    let Ok(mut sys) = sysinfo::System::new() else { return None };
    sys.refresh_processes(sysinfo::ProcessesToUpdate::All, true);
    let names: Vec<String> = pids
        .iter()
        .filter_map(|p| sys.process(sysinfo::Pid::from(*p as usize)))
        .map(|p| match p.exe() {
            Some(exe) => exe.to_string_lossy().into_owned(),
            None => p.name().to_string_lossy().into_owned(),
        })
        .collect();
    Some(meeting_apps(names.iter().map(String::as_str)))
}

#[cfg(not(any(target_os = "windows", target_os = "macos")))]
pub fn meeting_apps_on_mic() -> Option<Vec<String>> {
    None
}

/// Display names of the known meeting apps among these processes, without duplicates.
pub fn meeting_apps<'a>(processes: impl Iterator<Item = &'a str>) -> Vec<String> {
    let mut out: Vec<String> = vec![];
    for app in processes.filter_map(app_display_name) {
        if !out.iter().any(|a| a == app) {
            out.push(app.to_string());
        }
    }
    out.sort();
    out
}

#[cfg(target_os = "windows")]
mod win {
    use winreg::enums::HKEY_CURRENT_USER;
    use winreg::RegKey;

    /// Registry names of the apps using the microphone now (excluding OpenMind), from the privacy
    /// settings' record of microphone use. `None` when the record cannot be read.
    pub fn mic_holders() -> Option<Vec<String>> {
        const BASE: &str = r"Software\Microsoft\Windows\CurrentVersion\CapabilityAccessManager\ConsentStore\microphone";
        let base = RegKey::predef(HKEY_CURRENT_USER).open_subkey(BASE).ok()?;
        let in_use = |k: &RegKey| -> bool {
            let start: u64 = k.get_value("LastUsedTimeStart").unwrap_or(0);
            let stop: u64 = k.get_value("LastUsedTimeStop").unwrap_or(1);
            start > 0 && stop == 0
        };
        let mut out = vec![];
        let mut check = |parent: &RegKey| {
            for name in parent.enum_keys().flatten() {
                if name.to_lowercase().contains("openmind") {
                    continue;
                }
                if parent.open_subkey(&name).is_ok_and(|k| in_use(&k)) {
                    out.push(name);
                }
            }
        };
        check(&base);
        if let Ok(np) = base.open_subkey("NonPackaged") {
            check(&np);
        }
        Some(out)
    }
}

/// macOS can tell us the default microphone is in use, not by whom: name it after a running
/// meeting app when there is one.
#[cfg(target_os = "macos")]
pub fn mic_users() -> Vec<String> {
    if !mac::default_input_running() {
        return vec![];
    }
    let mut apps: Vec<String> = process_names()
        .iter()
        .filter_map(|p| app_display_name(p))
        .filter(|a| *a != "Browser")
        .map(String::from)
        .collect();
    apps.sort();
    apps.dedup();
    if apps.is_empty() {
        apps.push("An app".into());
    }
    apps
}

#[cfg(not(any(target_os = "windows", target_os = "macos")))]
pub fn mic_users() -> Vec<String> {
    vec![]
}

#[cfg(target_os = "macos")]
mod mac {
    use objc2_core_audio::{
        kAudioDevicePropertyDeviceIsRunningSomewhere, kAudioHardwarePropertyDefaultInputDevice,
        kAudioHardwarePropertyProcessObjectList, kAudioObjectPropertyElementMain, kAudioObjectPropertyScopeGlobal,
        kAudioObjectSystemObject, kAudioProcessPropertyIsRunningInput, kAudioProcessPropertyPID,
        AudioObjectGetPropertyData, AudioObjectGetPropertyDataSize, AudioObjectID, AudioObjectPropertyAddress,
    };
    use std::ffi::c_void;
    use std::ptr::NonNull;

    fn get_u32(object: AudioObjectID, selector: u32) -> Option<u32> {
        let mut addr = AudioObjectPropertyAddress {
            mSelector: selector,
            mScope: kAudioObjectPropertyScopeGlobal,
            mElement: kAudioObjectPropertyElementMain,
        };
        let mut value: u32 = 0;
        let mut size = std::mem::size_of::<u32>() as u32;
        // SAFETY: all pointers are valid for the duration of the call and `size` matches `value`.
        let status = unsafe {
            AudioObjectGetPropertyData(
                object,
                NonNull::from(&mut addr),
                0,
                std::ptr::null(),
                NonNull::from(&mut size),
                NonNull::from(&mut value).cast::<c_void>(),
            )
        };
        (status == 0).then_some(value)
    }

    pub fn default_input_running() -> bool {
        let Some(dev) = get_u32(kAudioObjectSystemObject as AudioObjectID, kAudioHardwarePropertyDefaultInputDevice)
        else {
            return false;
        };
        dev != 0 && get_u32(dev, kAudioDevicePropertyDeviceIsRunningSomewhere).unwrap_or(0) != 0
    }

    /// Process IDs of the processes recording audio now, from Core Audio's process objects
    /// (macOS 14.2+). `None` when Core Audio cannot list them.
    pub fn input_pids() -> Option<Vec<i32>> {
        let system = kAudioObjectSystemObject as AudioObjectID;
        let mut addr = AudioObjectPropertyAddress {
            mSelector: kAudioHardwarePropertyProcessObjectList,
            mScope: kAudioObjectPropertyScopeGlobal,
            mElement: kAudioObjectPropertyElementMain,
        };
        let mut size: u32 = 0;
        // SAFETY: valid pointers for the duration of the call.
        let status = unsafe {
            AudioObjectGetPropertyDataSize(
                system,
                NonNull::from(&mut addr),
                0,
                std::ptr::null(),
                NonNull::from(&mut size),
            )
        };
        if status != 0 {
            return None;
        }
        let count = size as usize / std::mem::size_of::<AudioObjectID>();
        if count == 0 {
            return Some(vec![]);
        }
        let mut objects: Vec<AudioObjectID> = vec![0; count];
        let mut size = (count * std::mem::size_of::<AudioObjectID>()) as u32;
        // SAFETY: `objects` holds `size` bytes; Core Audio writes at most that many and reports how many.
        let status = unsafe {
            AudioObjectGetPropertyData(
                system,
                NonNull::from(&mut addr),
                0,
                std::ptr::null(),
                NonNull::from(&mut size),
                NonNull::new(objects.as_mut_ptr().cast::<c_void>())?,
            )
        };
        if status != 0 {
            return None;
        }
        objects.truncate(size as usize / std::mem::size_of::<AudioObjectID>());
        Some(
            objects
                .into_iter()
                .filter(|p| get_u32(*p, kAudioProcessPropertyIsRunningInput).unwrap_or(0) != 0)
                .filter_map(|p| get_u32(p, kAudioProcessPropertyPID).map(|pid| pid as i32))
                .collect(),
        )
    }
}

// ---- calendar -----------------------------------------------------------------------------

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct CalendarEvent {
    pub uid: String,
    pub title: String,
    pub start: DateTime<Utc>,
    pub end: DateTime<Utc>,
    pub location: Option<String>,
    pub url: Option<String>,
}

pub async fn fetch_calendar(url: &str) -> Result<String> {
    let url = url.trim().replacen("webcal://", "https://", 1);
    let resp = reqwest::Client::new()
        .get(&url)
        .timeout(std::time::Duration::from_secs(20))
        .send()
        .await
        .context("cannot fetch calendar")?
        .error_for_status()?;
    Ok(resp.text().await?)
}

/// Timed events (not all-day) overlapping `[from, to]`, with recurring events expanded.
pub fn events_between(ics: &str, from: DateTime<Utc>, to: DateTime<Utc>) -> Result<Vec<CalendarEvent>> {
    use icalendar::{Calendar, CalendarDateTime, Component, DatePerhapsTime, EventLike};
    let cal: Calendar = ics.parse().map_err(|e| anyhow::anyhow!("invalid calendar: {e}"))?;
    let to_utc = |d: &DatePerhapsTime| -> Option<DateTime<Utc>> {
        match d {
            DatePerhapsTime::DateTime(CalendarDateTime::Floating(n)) => {
                n.and_local_timezone(chrono::Local).single().map(|t| t.with_timezone(&Utc))
            }
            DatePerhapsTime::DateTime(dt) => dt.try_into_utc(),
            DatePerhapsTime::Date(_) => None, // all-day: not a meeting to record
        }
    };
    // Occurrences of a recurring event that a RECURRENCE-ID copy moves or cancels: the copy
    // replaces the occurrence at its original time (uid + original start).
    let overridden: std::collections::HashSet<(String, DateTime<Utc>)> = cal
        .calendar_events()
        .filter_map(|ev| Some((ev.get_uid()?.to_string(), ev.get_recurrence_id().as_ref().and_then(to_utc)?)))
        .collect();
    let mut out = vec![];
    for ev in cal.calendar_events() {
        if ev.property_value("STATUS").is_some_and(|s| s.eq_ignore_ascii_case("CANCELLED")) {
            continue;
        }
        let Some(start) = ev.get_start().as_ref().and_then(to_utc) else { continue };
        let end = ev.get_end().as_ref().and_then(to_utc).unwrap_or(start + Duration::minutes(30));
        let len = end - start;
        let base = CalendarEvent {
            uid: ev.get_uid().unwrap_or_default().to_string(),
            title: ev.get_summary().unwrap_or("Meeting").to_string(),
            start,
            end,
            location: ev.get_location().map(String::from),
            url: ev.get_url().map(String::from),
        };
        if ev.property_value("RRULE").is_some() {
            let Ok(set) = ev.get_recurrence() else { continue };
            let tz = rrule::Tz::UTC;
            let occ = set.after((from - len).with_timezone(&tz)).before(to.with_timezone(&tz)).all(100);
            for d in occ.dates {
                let s = d.with_timezone(&Utc);
                if !overridden.contains(&(base.uid.clone(), s)) {
                    out.push(CalendarEvent { start: s, end: s + len, ..base.clone() });
                }
            }
        } else if start <= to && end >= from {
            out.push(base);
        }
    }
    // Defensive: drop exact duplicates (same uid and start).
    out.sort_by(|a, b| a.start.cmp(&b.start).then(a.uid.cmp(&b.uid)));
    out.dedup_by(|a, b| a.uid == b.uid && a.start == b.start);
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::TimeZone;

    const ICS: &str = "BEGIN:VCALENDAR\r\nVERSION:2.0\r\nPRODID:test\r\n\
BEGIN:VEVENT\r\nUID:one\r\nSUMMARY:Design review\r\nDTSTART:20261217T150000Z\r\nDTEND:20261217T160000Z\r\nEND:VEVENT\r\n\
BEGIN:VEVENT\r\nUID:standup\r\nSUMMARY:Standup\r\nDTSTART:20261201T090000Z\r\nDTEND:20261201T091500Z\r\nRRULE:FREQ=DAILY;COUNT=60\r\nEND:VEVENT\r\n\
BEGIN:VEVENT\r\nUID:allday\r\nSUMMARY:Holiday\r\nDTSTART;VALUE=DATE:20261217\r\nEND:VEVENT\r\n\
BEGIN:VEVENT\r\nUID:gone\r\nSUMMARY:Cancelled\r\nSTATUS:CANCELLED\r\nDTSTART:20261217T120000Z\r\nDTEND:20261217T130000Z\r\nEND:VEVENT\r\n\
END:VCALENDAR\r\n";

    #[test]
    fn parses_single_and_recurring_events() {
        let from = Utc.with_ymd_and_hms(2026, 12, 17, 0, 0, 0).unwrap();
        let to = Utc.with_ymd_and_hms(2026, 12, 17, 23, 59, 0).unwrap();
        let evs = events_between(ICS, from, to).unwrap();
        let titles: Vec<_> = evs.iter().map(|e| e.title.as_str()).collect();
        assert_eq!(titles, ["Standup", "Design review"]);
        assert_eq!(evs[0].start, Utc.with_ymd_and_hms(2026, 12, 17, 9, 0, 0).unwrap());
        assert_eq!(evs[0].end - evs[0].start, Duration::minutes(15));
    }

    #[test]
    fn recurrence_overrides_move_and_cancel_occurrences() {
        // Daily standup at 09:00; on the 17th it moves to 11:00, on the 18th it is cancelled.
        let ics = "BEGIN:VCALENDAR\r\nVERSION:2.0\r\nPRODID:test\r\n\
BEGIN:VEVENT\r\nUID:standup\r\nSUMMARY:Standup\r\nDTSTART:20261201T090000Z\r\nDTEND:20261201T091500Z\r\nRRULE:FREQ=DAILY;COUNT=60\r\nEND:VEVENT\r\n\
BEGIN:VEVENT\r\nUID:standup\r\nSUMMARY:Standup (moved)\r\nRECURRENCE-ID:20261217T090000Z\r\nDTSTART:20261217T110000Z\r\nDTEND:20261217T111500Z\r\nEND:VEVENT\r\n\
BEGIN:VEVENT\r\nUID:standup\r\nSUMMARY:Standup\r\nSTATUS:CANCELLED\r\nRECURRENCE-ID:20261218T090000Z\r\nDTSTART:20261218T090000Z\r\nDTEND:20261218T091500Z\r\nEND:VEVENT\r\n\
END:VCALENDAR\r\n";
        let from = Utc.with_ymd_and_hms(2026, 12, 17, 0, 0, 0).unwrap();
        let to = Utc.with_ymd_and_hms(2026, 12, 19, 23, 59, 0).unwrap();
        let evs = events_between(ics, from, to).unwrap();
        let got: Vec<_> = evs.iter().map(|e| (e.title.as_str(), e.start)).collect();
        assert_eq!(
            got,
            [
                ("Standup (moved)", Utc.with_ymd_and_hms(2026, 12, 17, 11, 0, 0).unwrap()),
                ("Standup", Utc.with_ymd_and_hms(2026, 12, 19, 9, 0, 0).unwrap()),
            ]
        );
    }

    #[test]
    fn app_names() {
        assert_eq!(app_display_name(r"C:#Program Files#Zoom#bin#Zoom.exe"), Some("Zoom"));
        assert_eq!(app_display_name("MSTeams_8wekyb3d8bbwe"), Some("Microsoft Teams"));
        assert_eq!(app_display_name("notepad.exe"), None);
        assert_eq!(
            app_display_name("/Applications/Google Chrome.app/Contents/MacOS/Google Chrome Helper"),
            Some("Browser")
        );
        assert_eq!(app_display_name("ms-teams.exe"), Some("Microsoft Teams"));
        assert_eq!(app_display_name("zoom.us"), Some("Zoom"));
        assert_eq!(app_display_name("Arc"), Some("Browser"));
        assert_eq!(app_display_name("searchpartyd"), None);
        assert_eq!(app_display_name("/System/Library/Frameworks/WebKit.framework/XPCServices/com.apple.WebKit.GPU.xpc/Contents/MacOS/com.apple.WebKit.GPU"), Some("Browser"));
        assert_eq!(app_display_name("/usr/libexec/avconferenced"), Some("FaceTime"));
        assert_eq!(app_display_name("Microsoft Edge Helper"), Some("Browser"));
    }

    #[test]
    fn only_meeting_apps_count_as_calls() {
        let procs = [
            r"C:#Program Files#Zoom#bin#Zoom.exe",
            "MSTeams_8wekyb3d8bbwe",
            r"C:#Program Files#Google#Chrome#Application#chrome.exe",
            r"C:#Program Files (x86)#Microsoft#Edge#Application#msedge.exe",
            r"C:#Tools#Dictation#dictate.exe",
            "/Applications/zoom.us.app/Contents/MacOS/zoom.us",
        ];
        assert_eq!(meeting_apps(procs.into_iter()), ["Browser", "Microsoft Teams", "Zoom"]);
    }
}
