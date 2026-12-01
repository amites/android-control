use super::*;

pub(crate) struct Args<'a>(pub(crate) &'a Map<String, Value>);

/// 数字，或写成字符串的数字（toolkit 的 pydantic 也接受 "3"）
pub(crate) fn number(v: &Value) -> Option<f64> {
    v.as_f64().or_else(|| v.as_str()?.trim().parse().ok()).filter(|x: &f64| x.is_finite())
}

/// 参数给了但类型不对就报错，不再悄悄用默认值（例如 index: -1 原来会点第 0 个）
impl Args<'_> {
    pub(crate) fn get(&self, k: &str) -> Option<&Value> {
        self.0.get(k).filter(|v| !v.is_null())
    }
    pub(crate) fn f(&self, k: &str) -> Result<f64, String> {
        self.opt_f(k)?.ok_or_else(|| actl_l10n::trf!("缺少数字参数 {k}", "missing number parameter {k}"))
    }
    pub(crate) fn f_or(&self, k: &str, d: f64) -> Result<f64, String> {
        Ok(self.opt_f(k)?.unwrap_or(d))
    }
    pub(crate) fn opt_f(&self, k: &str) -> Result<Option<f64>, String> {
        self.get(k)
            .map(|v| number(v).ok_or_else(|| actl_l10n::trf!("参数 {k} 要是数字", "parameter {k} must be a number")))
            .transpose()
    }
    pub(crate) fn s(&self, k: &str) -> Result<String, String> {
        self.get(k)
            .and_then(Value::as_str)
            .map(str::to_owned)
            .ok_or_else(|| actl_l10n::trf!("缺少文字参数 {k}", "missing text parameter {k}"))
    }
    pub(crate) fn s_or(&self, k: &str, d: &str) -> Result<String, String> {
        match self.get(k) {
            None => Ok(d.to_owned()),
            Some(v) => v
                .as_str()
                .map(str::to_owned)
                .ok_or_else(|| actl_l10n::trf!("参数 {k} 要是文字", "parameter {k} must be text")),
        }
    }
    pub(crate) fn u_or(&self, k: &str, d: usize) -> Result<usize, String> {
        match self.get(k) {
            None => Ok(d),
            Some(v) => number(v).filter(|x| *x >= 0.0 && x.fract() == 0.0).map(|x| x as usize).ok_or_else(|| {
                actl_l10n::trf!("参数 {k} 要是非负整数", "parameter {k} must be a non-negative integer")
            }),
        }
    }
    /// A whole number that fits `u32`, or `d` when not given
    pub(crate) fn int_or(&self, k: &str, d: u32) -> Result<u32, String> {
        match self.get(k) {
            None => Ok(d),
            Some(v) => number(v)
                .filter(|x| *x >= 0.0 && x.fract() == 0.0 && *x <= f64::from(u32::MAX))
                .map(|x| x as u32)
                .ok_or_else(|| {
                    actl_l10n::trf!("参数 {k} 要是非负整数", "parameter {k} must be a non-negative integer")
                }),
        }
    }
    /// 连点次数：不给是 1，给了要是 1 到 [`MAX_TAP_COUNT`] 的整数
    pub(crate) fn count(&self, k: &str) -> Result<u32, String> {
        match self.u_or(k, 1)? {
            n @ 1.. if n <= MAX_TAP_COUNT as usize => Ok(n as u32),
            _ => Err(actl_l10n::trf!(
                "参数 {k} 要是 1 到 {MAX_TAP_COUNT} 的整数",
                "parameter {k} must be a whole number from 1 to {MAX_TAP_COUNT}"
            )),
        }
    }
    pub(crate) fn b_or(&self, k: &str, d: bool) -> Result<bool, String> {
        match self.get(k) {
            None => Ok(d),
            Some(Value::Bool(b)) => Ok(*b),
            Some(Value::String(s)) if s.eq_ignore_ascii_case("true") => Ok(true),
            Some(Value::String(s)) if s.eq_ignore_ascii_case("false") => Ok(false),
            Some(_) => Err(actl_l10n::trf!("参数 {k} 要是 true 或 false", "parameter {k} must be true or false")),
        }
    }
}

/// 工具调用 → 守护进程请求
/// `android_tap_element` 的 `scroll` / `max_scrolls`：没给 scroll 时不滑
pub(crate) fn scroll_search(a: &Args) -> Result<Option<actl_protocol::ScrollSearch>, String> {
    let dir = a.s_or("scroll", "")?;
    let max = a.u_or("max_scrolls", 8)?;
    if dir.is_empty() {
        return Ok(None);
    }
    checked_scroll(&dir, max).map(Some)
}

pub(crate) fn checked_scroll(dir: &str, max: usize) -> Result<protocol::ScrollSearch, String> {
    let down = match dir {
        "down" => true,
        "up" => false,
        _ => return Err(actl_l10n::trf!("参数 scroll 要是 down 或 up", "parameter scroll must be down or up")),
    };
    if max == 0 || max > actl_protocol::MAX_SEARCH_SCROLLS as usize {
        return Err(actl_l10n::trf!(
            "参数 max_scrolls 要在 1 到 {} 之间",
            "parameter max_scrolls must be between 1 and {}",
            actl_protocol::MAX_SEARCH_SCROLLS
        ));
    }
    Ok(protocol::ScrollSearch { down, max: max as u32 })
}

pub(crate) fn element_selector(a: &Args) -> Result<protocol::ElementSelector, String> {
    let kind = a.s_or("kind", "")?.trim().to_owned();
    let id = a.s_or("id", "")?;
    let mode = match a.s_or("match", "auto")?.as_str() {
        "auto" => protocol::MatchMode::Auto,
        "exact" => protocol::MatchMode::Exact,
        "contains" => protocol::MatchMode::Contains,
        _ => {
            return Err(actl_l10n::tr!(
                "参数 match 只能是 auto、exact 或 contains",
                "parameter match must be auto, exact, or contains"
            )
            .into());
        }
    };
    Ok(protocol::ElementSelector { kind: (!kind.is_empty()).then_some(kind), id: (!id.is_empty()).then_some(id), mode })
}

pub fn to_request(name: &str, args: &Map<String, Value>) -> Result<Request, String> {
    let a = Args(args);
    Ok(match name {
        "android_status" => Request::Status,
        "android_screenshot" => {
            let r = [a.opt_f("x")?, a.opt_f("y")?, a.opt_f("width")?, a.opt_f("height")?];
            let region = match r {
                [None, None, None, None] => None,
                [Some(x), Some(y), Some(w), Some(h)] => Some((x, y, w, h)),
                _ => {
                    return Err(actl_l10n::tr!(
                        "放大区域要同时给出 x、y、width、height",
                        "a zoom region needs all of x, y, width and height"
                    )
                    .into());
                }
            };
            Request::Screenshot { region }
        }
        "android_list_elements" => Request::ListElements {
            filter: a.s_or("filter", "")?,
            limit: a.u_or("limit", 150)?,
            max_age_ms: 0,
            keep_locked: false,
            full_text: a.b_or("full_text", false)?,
        },
        "android_scroll_collect" => {
            let limit = a.u_or("limit", protocol::MAX_SCROLL_ROWS)?;
            if !(1..=protocol::MAX_SCROLL_ROWS).contains(&limit) {
                return Err(actl_l10n::trf!(
                    "limit 要在 1 到 {} 之间",
                    "limit must be between 1 and {}",
                    protocol::MAX_SCROLL_ROWS
                ));
            }
            let scroll = checked_scroll(&a.s_or("scroll", "down")?, a.u_or("max_scrolls", 8)?)?;
            let x = a.opt_f("x")?;
            if x.is_some_and(|x| !x.is_finite() || x < 0.0) {
                return Err(actl_l10n::tr!("x 不能是负数", "x can't be negative").into());
            }
            Request::ScrollCollect(protocol::ScrollCollect {
                down: scroll.down,
                max_scrolls: scroll.max,
                until: a.s_or("until", "")?,
                filter: a.s_or("filter", "")?,
                limit,
                x,
            })
        }
        "android_tap" => Request::Tap { x: a.f("x")?, y: a.f("y")?, count: a.count("count")? },
        "android_tap_element" => Request::TapElement {
            text: a.s("text")?,
            index: a.u_or("index", 0)?,
            max_age_ms: 0,
            scroll: scroll_search(&a)?,
            selector: element_selector(&a)?,
        },
        "android_long_press" => Request::LongPress { x: a.f("x")?, y: a.f("y")?, seconds: a.f_or("seconds", 1.0)? },
        "android_swipe" => Request::Swipe {
            from: (a.f("from_x")?, a.f("from_y")?),
            to: (a.f("to_x")?, a.f("to_y")?),
            seconds: a.f_or("seconds", 0.3)?,
            hold: a.f_or("hold", 0.0)?,
        },
        "android_type_text" => {
            let text = a.s("text")?;
            let submit = a.b_or("submit", false)?;
            // an empty `field` names nothing: no check. One of only spaces is a mistake, refused below as too short
            let given = a.s_or("field", "")?;
            let field = (!given.is_empty()).then(|| given.trim().to_owned());
            if field.as_ref().is_some_and(|f| f.chars().count() < protocol::MIN_FIELD_LEN) {
                return Err(actl_l10n::trf!(
                    "field 至少要 {} 个字符,什么都没输;写标签或 id 的一部分,或 password",
                    "field needs at least {} characters, nothing typed; give a part of the label or id, or password",
                    protocol::MIN_FIELD_LEN
                ));
            }
            match (a.b_or("replace", false)?, field) {
                (true, None) => Request::ReplaceText { text, submit },
                (true, Some(field)) => Request::ReplaceTextIn { text, submit, field },
                (false, None) => Request::TypeText { text, submit },
                (false, Some(field)) => Request::TypeTextInto { text, submit, field },
            }
        }
        "android_press_button" => Request::PressButton { button: a.s("button")? },
        "android_list_apps" => Request::ListApps { include_system: a.b_or("include_system", false)? },
        "android_launch_app" => Request::LaunchApp { app: a.s("app")? },
        "android_terminate_app" => Request::TerminateApp { app: a.s("app")? },
        "android_open_url" => Request::OpenUrl { url: a.s("url")? },
        "android_list_devices" => Request::ListDevices,
        "android_select_device" => Request::SelectDevice { device: a.s("device")? },
        "android_app_logs" => Request::AppLogs {
            process: a.s_or("process", "")?,
            grep: a.s_or("grep", "")?,
            since_secs: a.u_or("since", 60)? as u64,
            limit: a.u_or("limit", 100)?,
            errors_only: a.b_or("errors_only", false)?,
        },
        "android_crash_reports" => Request::CrashReports { filter: a.s_or("filter", "")?, name: a.s_or("name", "")? },
        "android_install_app" => Request::InstallApp { path: a.s("path")? },
        "android_uninstall_app" => Request::UninstallApp { app: a.s("app")? },
        "android_web_targets" => Request::WebTargets,
        "android_web_eval" => {
            let secs = a.f_or("timeout", 10.0)?;
            if !(0.0..=60.0).contains(&secs) {
                return Err(
                    actl_l10n::tr!("timeout 要在 0 到 60 秒之间", "timeout must be between 0 and 60 seconds").into()
                );
            }
            Request::WebEval {
                target: a.s_or("target", "")?,
                expression: a.s("expression")?,
                timeout_ms: (secs * 1000.0) as u64,
            }
        }
        "android_wait_for_device" => {
            let secs = a.f_or("timeout", protocol::WAIT_DEVICE_DEFAULT_SECS as f64)?;
            Request::WaitForDevice { timeout_ms: (secs.clamp(0.0, 1e7) * 1000.0) as u64 }
        }
        "android_record_start" => Request::RecordStart {
            max_seconds: a.int_or("max_seconds", protocol::RECORD_DEFAULT_SECONDS)?,
            bit_rate_mbps: a.int_or("bit_rate_mbps", protocol::RECORD_DEFAULT_MBPS)?,
            size: Some(a.s_or("size", "")?).filter(|s| !s.trim().is_empty()),
        },
        "android_record_stop" => {
            Request::RecordStop { path: Some(a.s_or("path", "")?).filter(|s| !s.trim().is_empty()) }
        }
        "android_set_permission" => {
            let state = a.s("state")?;
            Request::SetPermission {
                app: a.s("app")?,
                permission: a.s("permission")?,
                state: protocol::PermissionState::parse(&state)
                    .ok_or(actl_l10n::tr!("state 只能是 grant 或 revoke", "state must be grant or revoke"))?,
            }
        }
        "android_wait_for" => {
            let secs = a.f_or("timeout", 5.0)?;
            if !(0.0..=30.0).contains(&secs) {
                return Err(
                    actl_l10n::tr!("timeout 要在 0 到 30 秒之间", "timeout must be between 0 and 30 seconds").into()
                );
            }
            let text = a.s("text")?;
            let selector = element_selector(&a)?;
            let timeout_ms = (secs * 1000.0) as u64;
            match a.s_or("state", "appeared")?.as_str() {
                "appeared" => Request::WaitFor { text, timeout_ms, selector },
                "disappeared" => Request::WaitForDisappearance { text, timeout_ms, selector },
                _ => {
                    return Err(actl_l10n::tr!(
                        "state 只能是 appeared 或 disappeared",
                        "state must be appeared or disappeared"
                    )
                    .into());
                }
            }
        }
        other => return Err(actl_l10n::trf!("未知工具 {other}", "unknown tool {other}")),
    })
    .and_then(|r| r.check_values().map(|()| r))
}

/// 操作后顺带返回什么
#[derive(Debug, Clone, PartialEq)]
pub enum Then {
    None,
    Elements(String),
    Screenshot(Option<(f64, f64, f64, f64)>),
}

/// then 带的选项：返回什么 + 最多等多久让界面稳定
#[derive(Debug, Clone, PartialEq)]
pub struct ThenOpts {
    pub then: Then,
    pub settle_ms: u64,
}

pub fn parse_then(args: &Map<String, Value>) -> Result<ThenOpts, String> {
    let a = Args(args);
    let then = match a.s_or("then", "none")?.as_str() {
        "none" | "" => Then::None,
        "elements" => Then::Elements(a.s_or("then_filter", "")?),
        "screenshot" => {
            let region =
                match a.get("then_region") {
                    None => None,
                    Some(v) => {
                        let xs: Option<Vec<f64>> = v.as_array().map(|arr| arr.iter().filter_map(number).collect());
                        match xs.as_deref() {
                            Some([x, y, w, h]) if *w > 0.0 && *h > 0.0 => Some((*x, *y, *w, *h)),
                            _ => return Err(actl_l10n::tr!(
                                "then_region 要是 [x, y, width, height] 四个数,宽高大于 0",
                                "then_region must be four numbers [x, y, width, height], with width and height above 0"
                            )
                            .into()),
                        }
                    }
                };
            Then::Screenshot(region)
        }
        other => {
            return Err(actl_l10n::trf!(
                "then 只能是 none / elements / screenshot,不是 {other}",
                "then must be none / elements / screenshot, not {other}"
            ));
        }
    };
    let secs = a.f_or("then_settle", THEN_SETTLE_MS as f64 / 1000.0)?;
    if !(0.0..=10.0).contains(&secs) {
        return Err(
            actl_l10n::tr!("then_settle 要在 0 到 10 秒之间", "then_settle must be between 0 and 10 seconds").into()
        );
    }
    Ok(ThenOpts { then, settle_ms: (secs * 1000.0) as u64 })
}

/// Each tool's argument names: the properties of its input schema, the developer tools' and
/// [`task::CONFIRM_TOOL`]'s included
pub(crate) static ARG_NAMES: std::sync::LazyLock<std::collections::HashMap<String, Vec<String>>> =
    std::sync::LazyLock::new(|| {
        tools_with(true)
            .into_iter()
            .chain([confirm_tool()])
            .map(|t| {
                let names = t
                    .input_schema
                    .get("properties")
                    .and_then(Value::as_object)
                    .map(|p| p.keys().cloned().collect())
                    .unwrap_or_default();
                (t.name.to_string(), names)
            })
            .collect()
    });

/// Refuses an argument `tool` doesn't take, before anything is done. Unknown arguments used to be dropped: a call
/// with a misspelt name, or with one this version doesn't have yet, ran with the default instead and reported success
/// (`android_wait_for` with `state: "disappeared"` answered “appeared” at once, #158). `extra`: names taken besides the
/// schema's (a batch step's `tool`); `then` and the like are only taken where the schema lists them, so not in a
/// batch's steps (the batch's own then applies). A tool this server doesn't know is left to the call to refuse
pub fn check_args(tool: &str, args: &Map<String, Value>, extra: &[&str], then: bool) -> Result<(), String> {
    let Some(names) = ARG_NAMES.get(tool) else { return Ok(()) };
    let then_names = ["then", "then_filter", "then_region", "then_settle"];
    let takes = |k: &str| (names.iter().any(|n| n == k) && (then || !then_names.contains(&k))) || extra.contains(&k);
    let mut unknown: Vec<&str> = args.keys().map(String::as_str).filter(|k| !takes(k)).collect();
    if unknown.is_empty() {
        return Ok(());
    }
    unknown.sort_unstable();
    let mut known: Vec<&str> =
        names.iter().map(String::as_str).filter(|k| takes(k)).chain(extra.iter().copied()).collect();
    known.sort_unstable();
    known.dedup();
    let sep = actl_l10n::tr!("、", ", ");
    let known = if known.is_empty() { actl_l10n::tr!("(无)", "(none)").to_owned() } else { known.join(sep) };
    Err(actl_l10n::trf!(
        "{tool} 没有参数 {},什么都没做;它的参数:{known}",
        "{tool} has no argument {}, nothing was done; its arguments: {known}",
        unknown.join(sep)
    ))
}
