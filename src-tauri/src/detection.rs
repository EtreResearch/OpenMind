//! Background watcher: notices calls in meeting apps and upcoming calendar events.

use chrono::{Duration, Utc};
use openmind_core::detect::{self, CalendarEvent};
use serde::Serialize;
use std::collections::HashSet;
use tauri::{AppHandle, Emitter, Manager};
use tauri_plugin_notification::NotificationExt;

use crate::state::AppState;

#[derive(Clone, Serialize)]
struct DetectedPayload {
    app: String,
    signal: &'static str,
}

fn notify(app: &AppHandle, title: &str, body: &str) {
    let _ = app.notification().builder().title(title).body(body).show();
}

pub fn spawn(app: AppHandle) {
    tauri::async_runtime::spawn(async move {
        let mut seen_calls: HashSet<String> = HashSet::new();
        let mut reminded: HashSet<(String, i64)> = HashSet::new();
        let mut auto_started: HashSet<(String, i64)> = HashSet::new();
        let mut last_calendar_fetch = Utc::now() - Duration::hours(1);
        let mut fetched_urls: Vec<String> = Vec::new();
        let mut tick: u64 = 0;
        loop {
            tokio::time::sleep(std::time::Duration::from_secs(10)).await;
            tick += 1;
            let state = app.state::<AppState>();
            let settings = state.settings();
            let recording = state.is_recording();

            // 1. Calls in progress (every 10 s).
            if settings.detection.watch_apps && !recording {
                let calls = tauri::async_runtime::spawn_blocking(detect::active_calls).await.unwrap_or_default();
                let now: HashSet<String> = calls.iter().map(|c| c.app.clone()).collect();
                for c in calls {
                    if !seen_calls.contains(&c.app) {
                        let _ = app.emit("meeting-detected", DetectedPayload { app: c.app.clone(), signal: c.signal });
                        notify(&app, &format!("{} call detected", c.app), "Open OpenMind to record and transcribe it.");
                    }
                }
                seen_calls = now;
            } else if recording {
                // Don't re-announce the call we're already recording.
                seen_calls = tauri::async_runtime::spawn_blocking(detect::active_calls)
                    .await
                    .unwrap_or_default()
                    .into_iter()
                    .map(|c| c.app)
                    .collect();
            }

            // 2. Calendar feeds (refresh every 5 min, and at once when the feed list changes).
            let urls = &settings.detection.calendar_urls;
            if *urls != fetched_urls {
                // Events from removed feeds must not trigger reminders or auto-start.
                fetched_urls = urls.clone();
                last_calendar_fetch = Utc::now() - Duration::hours(1);
                if !std::mem::take(&mut *state.upcoming.write()).is_empty() {
                    let _ = app.emit("calendar-updated", ());
                }
            }
            if !urls.is_empty() && Utc::now() - last_calendar_fetch > Duration::minutes(5) {
                last_calendar_fetch = Utc::now();
                let events = fetch_upcoming(urls).await;
                // The feeds may have changed while fetching; keep the result only if they did not.
                if state.settings().detection.calendar_urls == *urls {
                    *state.upcoming.write() = events;
                    let _ = app.emit("calendar-updated", ());
                }
            }

            // 3. Reminders and auto-start (every 30 s). The reminder comes `lead` minutes early;
            // auto-start waits for the meeting itself, so nothing is recorded before it begins.
            if tick % 3 == 0 {
                let now = Utc::now();
                let lead = Duration::minutes(settings.detection.remind_minutes_before.max(0));
                let auto_start = settings.detection.auto_start_calendar;
                let events: Vec<CalendarEvent> = state.upcoming.read().clone();
                for e in events {
                    let key = (e.uid.clone(), e.start.timestamp());
                    let live = now < e.start + Duration::minutes(5);
                    let begun = e.start <= now;
                    if live && e.start - lead <= now && reminded.insert(key.clone()) {
                        let _ = app.emit("calendar-reminder", &e);
                        // When the meeting has already begun, the start below says it all.
                        if !(auto_start && begun) {
                            let body = if auto_start {
                                "OpenMind will start recording when it begins."
                            } else {
                                "Open OpenMind to record this meeting."
                            };
                            notify(&app, &format!("Starting soon: {}", e.title), body);
                        }
                    }
                    if auto_start && live && begun && auto_started.insert(key) && !state.is_recording() {
                        let (app_c, title, end) = (app.clone(), e.title.clone(), e.end);
                        std::thread::spawn(move || match crate::recording::start(&app_c, Some(title), Some(end)) {
                            Ok(m) => {
                                notify(&app_c, "Recording started", &m.title);
                                let _ = app_c.emit("navigate-meeting", m.id);
                            }
                            Err(err) => notify(&app_c, "Could not start recording", &format!("{err:#}")),
                        });
                    }
                }
            }
        }
    });
}

pub async fn fetch_upcoming(urls: &[String]) -> Vec<CalendarEvent> {
    let now = Utc::now();
    let mut all = vec![];
    for url in urls.iter().filter(|u| !u.trim().is_empty()) {
        match detect::fetch_calendar(url).await {
            Ok(ics) => match detect::events_between(&ics, now - Duration::hours(1), now + Duration::days(2)) {
                Ok(evs) => all.extend(evs),
                Err(e) => log::warn!("calendar parse failed: {e:#}"),
            },
            Err(e) => log::warn!("calendar fetch failed: {e:#}"),
        }
    }
    all.sort_by_key(|e| e.start);
    all
}
