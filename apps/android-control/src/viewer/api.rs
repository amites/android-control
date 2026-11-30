//! The page's JSON (`GET /api/…`) from the daemon's answers: its snapshot and the facts it reports as data
//! ([`protocol::Data`]), never its text, which is worded for people and agents

use super::*;

/// One daemon request whose answer the page needs as data ([`protocol::Data`], not the text: that is worded for
/// people and agents and may change)
pub(super) async fn data_of(socket: &Path, req: Request) -> Result<Option<protocol::Data>, String> {
    answer_data(protocol::call(socket, &req, Some(Duration::from_secs(60))).await)
}

/// [`data_of`] for a check the page repeats anyway: [`protocol::Data::Busy`] when an action wanted the phone
/// ([`protocol::BACKGROUND`])
pub(super) async fn polled(socket: &Path, req: Request) -> Result<Option<protocol::Data>, String> {
    answer_data(protocol::call_background(socket, &req, Some(Duration::from_secs(60))).await)
}

fn answer_data(r: std::io::Result<Response>) -> Result<Option<protocol::Data>, String> {
    match r {
        Ok(Response::Text { data, .. }) => Ok(data),
        Ok(Response::Error { message, .. }) => Err(message),
        Ok(Response::Image { caption, .. }) => Err(caption),
        Err(e) => Err(e.to_string()),
    }
}

/// The device the viewer follows and how the page shows it. It follows the device the daemon controls: switched on
/// this page, on another page, with `android-control select`, or automatically after an unplug. The page notices
/// `serial` changing and moves its picture and panels over; until then its actions carry the old serial and are
/// refused, never sent to a phone the user isn't looking at.
///
/// `display` is the screen in points as it is turned now (pointer positions map to it); `width`/`height` the recorded
/// size in the natural orientation
pub(super) async fn info(ctx: &Ctx) -> Result<Value, String> {
    let s = crate::client::snapshot(&ctx.socket).await.map_err(|e| e.to_string())?;
    let serial = s.device.as_ref().map(|d| d.serial.as_str()).unwrap_or_default();
    *ctx.serial.lock().unwrap_or_else(|p| p.into_inner()) = serial.to_owned();
    let screen = screen_of(&s.persisted, serial);
    let size = s.display.as_ref().map(|d| (d.width, d.height)).or(screen);
    Ok(json!({
        "display": s.display,
        "width": screen.map(|s| s.0),
        "height": screen.map(|s| s.1),
        "serial": serial,
        // scrcpy-server is at hand: the picture's pointer drives a live finger; otherwise whole gestures over adb
        "live_touch": s.live_input,
        "device": s.device.as_ref().map(|d| &d.name),
        "model": s.device.as_ref().map(|d| &d.product_type),
        "family": family(size),
        "state": state_of(&s.state).0,
        // the phone's own H.264 can be tried (`/video`); otherwise the page goes straight to MJPEG (`/stream`)
        "device_video": s.live_input,
    }))
}

/// The page's name for a daemon state, and what goes with it (the last error, adb's word, the other instance)
pub(super) fn state_of(s: &DeviceState) -> (&'static str, Option<String>) {
    match s {
        DeviceState::Absent => ("Absent", None),
        DeviceState::NeedsTrust => ("NeedsTrust", None),
        DeviceState::Offline { adb } => ("Offline", Some(adb.clone())),
        DeviceState::Preparing { last_error } => ("Preparing", last_error.clone()),
        DeviceState::Ready => ("Ready", None),
        DeviceState::ClaimedElsewhere { by } => ("ClaimedElsewhere", Some(by.clone())),
        DeviceState::NeedsSelection => ("NeedsSelection", None),
    }
}

/// Shortest side, in points, from which a screen is a tablet's (Android's own `sw600dp` line)
const TABLET_MIN_SIDE: f64 = 600.0;

/// `phone`, `tablet` or `unknown`, by the screen's size in points
pub(super) fn family(size: Option<(f64, f64)>) -> &'static str {
    match size {
        Some((w, h)) if w > 0.0 && h > 0.0 => {
            if w.min(h) >= TABLET_MIN_SIDE {
                "tablet"
            } else {
                "phone"
            }
        }
        _ => "unknown",
    }
}

/// `{ serial, name, model, manufacturer, android, sdk, family }`; `persisted` gives the screen size for `family`
pub(super) fn device_json(d: &actl_device::DeviceInfo, persisted: &actl_daemon::core::Persisted) -> Value {
    json!({
        "serial": d.serial, "name": d.name, "model": d.product_type, "manufacturer": d.manufacturer,
        "android": d.product_version, "sdk": d.sdk, "family": family(screen_of(persisted, &d.serial)),
    })
}

/// `{ state, state_text, last_error?, device, auto_unlock, live_input, instance, devices, fixed, auto }` (`device` as
/// [`device_json`]): with [`devices`]'s list too (the same snapshot), so the device panel asks one request less each
/// round
pub(super) async fn daemon(ctx: &Ctx) -> Result<Value, String> {
    let s = crate::client::snapshot(&ctx.socket).await.map_err(|e| e.to_string())?;
    let (state, last_error) = state_of(&s.state);
    let mut v = json!({
        "state": state,
        "state_text": s.state.describe(),
        "last_error": last_error,
        "device": s.device.as_ref().map(|d| device_json(d, &s.persisted)),
        "auto_unlock": s.auto_unlock && !s.unlock_disabled,
        // the lock screen was typed into once and the phone stayed locked: off until `android-control unlock-reset`
        "unlock_disabled": s.unlock_disabled,
        // scrcpy-server at hand: live video, the live finger, Unicode typing
        "live_input": s.live_input,
        // whose viewer this is (`instance add` checks it reaches its own daemon)
        "instance": s.instance.as_ref().map(|i| json!({ "name": i.name, "id": i.id })),
    });
    let list = devices_of(&s);
    for k in ["devices", "fixed", "auto"] {
        v[k] = list[k].clone();
    }
    Ok(v)
}

/// `{ devices: [{ serial, name, model, manufacturer, android, sdk, family, controlled }], fixed, auto }`
pub(super) async fn devices(ctx: &Ctx) -> Result<Value, String> {
    let s = crate::client::snapshot(&ctx.socket).await.map_err(|e| e.to_string())?;
    Ok(devices_of(&s))
}

fn devices_of(s: &actl_daemon::Snapshot) -> Value {
    let cur = s.device.as_ref().map(|d| d.serial.as_str());
    let list: Vec<Value> = s
        .devices
        .iter()
        .map(|d| {
            let mut v = device_json(d, &s.persisted);
            // adb serials are case-sensitive
            v["controlled"] = (cur == Some(d.serial.as_str())).into();
            v
        })
        .collect();
    json!({"devices": list, "fixed": s.pinned_by_env, "auto": s.pinned.is_none()})
}

/// `{ ready, locked, possibly_locked, foreground, foreground_id, width, height, live_input }`
pub(super) async fn status(ctx: &Ctx) -> Result<Value, String> {
    let status = match polled(&ctx.socket, Request::Status).await? {
        Some(protocol::Data::Status(s)) => s,
        // the phone was busy with an action: the page keeps what it showed and asks again
        Some(protocol::Data::Busy) => return Ok(json!({"busy": true})),
        _ => protocol::StatusData::default(),
    };
    let mut v = status_json(&status);
    if let Some(id) = v["foreground_id"].as_str().map(str::to_owned) {
        v["foreground"] = app_name(ctx, &id).await.into();
    }
    Ok(v)
}

pub(super) fn status_json(s: &protocol::StatusData) -> Value {
    json!({
        "ready": s.ready,
        "locked": s.locked,
        "possibly_locked": s.possibly_locked,
        "foreground_id": s.foreground,
        "foreground": s.foreground,
        "width": s.width,
        "height": s.height,
        // scrcpy-server at hand: live finger, Unicode typing; without it adb's `input` (whole gestures, ASCII)
        "live_input": s.live_input,
    })
}

/// App names by package name, and the IDs the app lists didn't have when last read ([`app_name`])
#[derive(Default)]
pub(super) struct AppNames {
    known: HashMap<String, String>,
    missed: HashMap<String, std::time::Instant>,
}

/// An ID not in the app lists is looked for again only this much later: a process that isn't an installed app (some
/// of the system's) is in front for a while, and each status poll would read both lists again meanwhile
const MISSED_FOR: std::time::Duration = std::time::Duration::from_secs(60);

impl AppNames {
    /// Whether the lists should be read for `package`
    fn wants_lists(&self, package: &str, now: std::time::Instant) -> bool {
        !self.known.contains_key(package)
            && self.missed.get(package).is_none_or(|at| now.saturating_duration_since(*at) >= MISSED_FOR)
    }
}

/// The display name of an installed app ("Home screen" for a launcher, [`LAUNCHERS`]); the package name when unknown
pub(super) async fn app_name(ctx: &Ctx, package: &str) -> String {
    if LAUNCHERS.contains(&package) {
        return actl_l10n::tr!("主屏幕", "Home screen").into();
    }
    let mut names = ctx.names.lock().await;
    let now = std::time::Instant::now();
    if names.wants_lists(package, now) {
        let mut both = true;
        for system in [false, true] {
            match list_apps(ctx, system).await {
                Ok(list) => names.known.extend(list.into_iter().map(|(n, p)| (p, n))),
                Err(_) => both = false,
            }
        }
        // only when both lists were read: one that didn't come may have it, and is asked again next time
        if both && !names.known.contains_key(package) {
            if names.missed.len() > 200 {
                names.missed.clear();
            }
            names.missed.insert(package.to_owned(), now);
        }
    }
    names.known.get(package).cloned().unwrap_or_else(|| package.to_owned())
}

pub(super) async fn list_apps(ctx: &Ctx, system: bool) -> Result<Vec<(String, String)>, String> {
    Ok(match data_of(&ctx.socket, Request::ListApps { include_system: system }).await? {
        Some(protocol::Data::Apps { apps }) => apps.into_iter().map(|a| (a.name, a.package)).collect(),
        _ => Vec::new(),
    })
}

/// `{ apps: [{ name, package }] }`: the user's apps, and with `system` the system's too
pub(super) async fn apps(ctx: &Ctx, system: bool) -> Result<Value, String> {
    let mut all = list_apps(ctx, false).await?;
    if system {
        all.extend(list_apps(ctx, true).await?);
    }
    let mut seen = std::collections::HashSet::new();
    all.retain(|(_, b)| seen.insert(b.clone()));
    Ok(json!({"apps": all.iter().map(|(n, b)| json!({"name": n, "package": b})).collect::<Vec<_>>()}))
}

/// `{ elements: [{ type, label, x, y, width, height }] }`, `x`/`y` the top-left corner in points
/// `keep_locked`: a read-only visitor, for whom a locked phone isn't unlocked
pub(super) async fn elements(ctx: &Ctx, filter: &str, keep_locked: bool) -> Result<Value, String> {
    let req = Request::ListElements {
        filter: filter.to_owned(),
        limit: ELEMENT_LIMIT,
        max_age_ms: 0,
        keep_locked,
        full_text: false,
    };
    Ok(serde_json::to_value(element_list(data_of(&ctx.socket, req).await?)).expect("element list is JSON"))
}

/// The elements in a [`protocol::Data::Elements`] as the page's JSON: `{ type, label, x, y, width, height }`
#[derive(Default, serde::Serialize)]
pub(super) struct ElementList {
    pub(super) elements: Vec<Value>,
    matched_count: Option<usize>,
    truncated: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    incomplete: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    incomplete_reason: Option<String>,
}

pub(super) fn element_list(data: Option<protocol::Data>) -> ElementList {
    match data {
        Some(protocol::Data::Elements { elements, matched_count, truncated, incomplete, incomplete_reason }) => {
            ElementList {
                elements: elements.into_iter().map(|e| json!(e)).collect(),
                matched_count,
                truncated,
                incomplete,
                incomplete_reason,
            }
        }
        _ => ElementList::default(),
    }
}

/// The recorded screen size in points (natural orientation), only if it belongs to `serial` (a size recorded
/// without a device is used as is, like the daemon does)
pub(super) fn screen_of(p: &actl_daemon::core::Persisted, serial: &str) -> Option<(f64, f64)> {
    p.screen_for(Some(serial)).map(|s| (s.width, s.height))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// An ID the app lists didn't have is looked for again only after a minute; a known one never
    /// A tablet from 600 points on its shorter side, as Android itself draws the line; nothing known, nothing said
    #[test]
    fn tablets_by_their_shorter_side() {
        assert_eq!(family(Some((411.0, 914.0))), "phone");
        assert_eq!(family(Some((914.0, 411.0))), "phone", "a phone turned");
        assert_eq!(family(Some((1280.0, 800.0))), "tablet");
        assert_eq!(family(Some((600.0, 960.0))), "tablet");
        assert_eq!(family(None), "unknown");
        assert_eq!(family(Some((0.0, 0.0))), "unknown");
    }

    #[test]
    fn an_unknown_app_is_looked_for_again_only_after_a_while() {
        let t0 = std::time::Instant::now();
        let mut names = AppNames::default();
        assert!(names.wants_lists("com.example.gone", t0));
        names.missed.insert("com.example.gone".into(), t0);
        assert!(!names.wants_lists("com.example.gone", t0 + std::time::Duration::from_secs(30)));
        assert!(names.wants_lists("com.example.gone", t0 + MISSED_FOR));
        names.known.insert("com.android.settings".into(), "Settings".into());
        assert!(!names.wants_lists("com.android.settings", t0));
    }
}
