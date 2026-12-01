//! Typing, replacing a field's text, and reading the focused field back to check what arrived.
//!
//! Printable ASCII is typed (`input text`, or the scrcpy session's text injection); anything else is pasted through
//! the scrcpy session (set the clipboard, paste, put the clipboard back), which `input` has no way to do.

use super::super::key;
use super::super::*;
use crate::protocol::MIN_FIELD_LEN;

/// After a replacement the field is read back this many times until it holds the text (each read waits for the
/// screen to go idle, so two is already a couple of seconds)
const READBACK_TRIES: u32 = 2;
/// Kinds of field whose text can be read back. A password field shows dots, so it can't be checked
const READABLE: [&str; 3] = ["TextField", "SearchField", "TextView"];
const SECURE: &str = "SecureTextField";
/// What a resource id's package part ends with: `com.app:id/email` is the field `email`
const ID_SEP: &str = ":id/";
/// `field` values that name any password field
const SECURE_WORDS: [&str; 2] = ["password", "secure"];
/// Between the characters typed again one by one when an app dropped the end of the text
const REPAIR_GAP: Duration = Duration::from_millis(150);
/// After a paste, before the clipboard is put back: the app reads the clipboard when the paste key arrives
const PASTE_LANDS: Duration = Duration::from_millis(300);
/// `input keycombination` exists from Android 12 (API 31)
const KEYCOMBINATION_SDK: u32 = 31;

/// The field that has input focus, as one read of the screen showed it
#[derive(Debug, Clone, PartialEq)]
pub(super) struct Focus {
    /// Its resource id, when it has one: tells the same field from another one in the next read
    id: String,
    kind: String,
    value: String,
    /// What names it: its hint, or its description ([`elements::Node::label`] of an editable field)
    label: String,
    /// Where it is, for telling fields without an id apart (a field that only grew is still the same)
    origin: (i64, i64),
}

impl Focus {
    fn secure(&self) -> bool {
        self.kind == SECURE
    }

    fn same_field(&self, o: &Focus) -> bool {
        if !self.id.is_empty() || !o.id.is_empty() { self.id == o.id } else { self.origin == o.origin }
    }

    /// What to call the field: its label, else the last part of its resource id; `None` when it has neither
    fn name(&self) -> Option<&str> {
        let id = self.id.rsplit_once(ID_SEP).map_or(self.id.as_str(), |(_, last)| last);
        [self.label.as_str(), id].into_iter().find(|s| !s.is_empty())
    }

    /// The field in words, for the result: `the password field “Password”`, `“Email” (TextField)`, or just its
    /// kind. Never its value
    fn describe(&self) -> String {
        match (self.name(), self.secure()) {
            (Some(n), true) => actl_l10n::trf!("密码框“{n}”", "the password field “{n}”"),
            (None, true) => actl_l10n::tr!("密码框", "the password field").into(),
            (Some(n), false) => format!("“{n}” ({})", self.kind),
            (None, false) => self.kind.clone(),
        }
    }

    /// ` into <field>`, for the end of a success message
    fn phrase_into(&self) -> String {
        actl_l10n::trf!("到{}", " into {}", self.describe())
    }

    /// The field as data for the response
    fn target(&self) -> FieldTarget {
        FieldTarget { kind: self.kind.clone(), label: self.label.clone(), id: self.id.clone() }
    }

    /// Whether `wanted` (the caller's `field`) names this field. `password` and `secure` name only a password
    /// field, never a plain one. Anything else, at least [`MIN_FIELD_LEN`] characters, names a field whose kind it
    /// equals or whose label or resource id contains it; case doesn't matter
    fn is_named(&self, wanted: &str) -> bool {
        let w = wanted.trim().to_lowercase();
        if SECURE_WORDS.contains(&w.as_str()) {
            return self.secure();
        }
        w.chars().count() >= MIN_FIELD_LEN
            && (self.kind.to_lowercase() == w
                || self.label.to_lowercase().contains(&w)
                || self.id.to_lowercase().contains(&w))
    }
}

/// The `field` the caller gave, when it says anything: an empty one is no `field`
fn wanted_field(field: Option<&str>) -> Option<&str> {
    field.map(str::trim).filter(|f| !f.is_empty())
}

/// Before anything is typed: the focused field must be the one `field` names. Without `field` nothing is checked.
/// With it and no readable focused field the text isn't typed blind
fn check_field(field: Option<&str>, focus: Option<&Focus>) -> Result<(), String> {
    let Some(wanted) = wanted_field(field) else { return Ok(()) };
    if wanted.chars().count() < MIN_FIELD_LEN {
        return Err(actl_l10n::trf!(
            "field 至少要 {MIN_FIELD_LEN} 个字符,什么都没输",
            "field needs at least {MIN_FIELD_LEN} characters; nothing typed"
        ));
    }
    match focus {
        Some(f) if f.is_named(wanted) => Ok(()),
        Some(f) => {
            let now = f.describe();
            Err(actl_l10n::trf!(
                "当前获得焦点的是 {now},不是“{wanted}”,什么都没输;先用 android_tap_element 点中要输入的输入框,再输入",
                "The focused field is {now}, not “{wanted}”; nothing typed. Tap the field you mean first (android_tap_element), then type"
            ))
        }
        None => Err(actl_l10n::trf!(
            "读不出当前获得焦点的输入框,核对不了是不是“{wanted}”,什么都没输;先用 android_tap_element 点中要输入的输入框,再输入",
            "Couldn't read which field has focus, so “{wanted}” can't be checked; nothing typed. Tap the field you mean first (android_tap_element), then type"
        )),
    }
}

/// The focused text field among the nodes read. This is the only place that depends on what a
/// [`Node`](elements::Node) holds of uiautomator's attributes
pub(super) fn focus_of(src: &elements::Source) -> Option<Focus> {
    src.nodes().find(|n| n.state.focused && (READABLE.contains(&n.kind.as_str()) || n.kind == SECURE)).map(|n| Focus {
        id: n.id.clone(),
        kind: n.kind.clone(),
        value: n.value.clone(),
        label: n.label.clone(),
        origin: (n.frame.x.round() as i64, n.frame.y.round() as i64),
    })
}

/// Whether a field read back after emptying it is empty. The dump's hint is already taken out of the value when it
/// says one ([`elements::Node`]: the value is empty when the text is the hint); a field still showing its own label
/// (old Android puts the hint where the text goes, with no hint attribute to tell) counts as empty too
fn cleared(value: &str, label: &str) -> bool {
    value.is_empty() || value == label
}

/// What reading the focused field again found
enum Reread {
    /// Its value, and its label ([`cleared`])
    Value(String, String),
    /// Another field has focus now
    Moved,
    /// No field has focus, its text can't be read (a password), or the screen couldn't be read
    Unreadable,
}

/// How text is about to be sent, decided before anything is: a text that can't be sent as a whole isn't sent in part
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum How {
    Typed,
    Pasted,
}

/// Printable ASCII can be typed as it is; line breaks between such stretches are Enter. Anything else (other
/// scripts, emoji, tabs) has to be pasted
fn how(text: &str) -> How {
    if text.chars().all(|c| c == '\n' || c == ' ' || c.is_ascii_graphic()) { How::Typed } else { How::Pasted }
}

impl Daemon {
    /// Whether the on-screen keyboard is up, as the input method service says; `None` when it doesn't say. For
    /// screens whose focused field isn't in the tree (a web page, a game's own text box)
    async fn keyboard_shown(&self, device: &Device) -> Option<bool> {
        let out = device.shell("dumpsys input_method | grep -E 'mInputShown|mImeWindowVis'").await.ok()?;
        if out.contains("mInputShown=true") {
            return Some(true);
        }
        out.contains("mInputShown=false").then_some(false)
    }

    /// The focused field now, compared with the one typing started in
    async fn reread(&self, g: &mut Inner, before: &Focus) -> Reread {
        let Ok(read) = Box::pin(self.read_screen(g)).await else { return Reread::Unreadable };
        match focus_of(&read.src) {
            Some(now) if !now.same_field(before) => Reread::Moved,
            Some(now) if now.secure() => Reread::Unreadable,
            Some(now) => Reread::Value(now.value, now.label),
            None => Reread::Unreadable,
        }
    }

    /// Sends `text` to whatever has focus. Refused before anything is sent when it needs pasting and there is no
    /// scrcpy session
    async fn send_text(&self, g: &mut Inner, device: &Device, text: &str) -> crate::error::Result<()> {
        if text.is_empty() {
            return Ok(());
        }
        let how = how(text);
        let live = self.session(g).await.is_some();
        if how == How::Pasted && !live {
            return Err(Error::preflight(actl_l10n::tr!(
                "这段文字里有 adb 的 input 输不了的字符(中文、表情等),要经 scrcpy 会话粘贴,但现在没有 scrcpy-server;运行 android-control doctor 看原因。纯英文数字可以照常输入",
                "This text has characters adb's input can't type (non-ASCII, emoji…); they are pasted through the scrcpy session, and there is no scrcpy-server now. Run android-control doctor to see why. Plain ASCII can still be typed"
            )));
        }
        let sent: actl_device::Result<()> = async {
            match how {
                How::Pasted => {
                    let s = g.session.as_mut().expect("checked above");
                    // the clipboard is the user's: what was on it comes back once the paste has landed
                    let old = s.clipboard().await.ok();
                    s.paste(text).await?;
                    if let Some(old) = old {
                        tokio::time::sleep(PASTE_LANDS).await;
                        if let Err(e) = s.set_clipboard(&old).await {
                            tracing::debug!("putting the clipboard back after a paste: {e}");
                        }
                    }
                    Ok(())
                }
                How::Typed => {
                    for (i, line) in text.split('\n').enumerate() {
                        if i > 0 {
                            match g.session.as_mut().filter(|_| live) {
                                Some(s) => s.keycode(key::ENTER, 0).await?,
                                None => device.keyevent(key::ENTER).await?,
                            }
                        }
                        if line.is_empty() {
                            continue;
                        }
                        match g.session.as_mut().filter(|_| live) {
                            Some(s) => s.text(line).await?,
                            None => device.type_ascii(line).await?,
                        }
                    }
                    Ok(())
                }
            }
        }
        .await;
        match sent {
            Ok(()) => Ok(()),
            Err(e @ DeviceError::InvalidInput(_)) => Err(Error::preflight(e)),
            Err(e) if live => {
                self.session_broke(g, &e).await;
                Err(Error::action(
                    Delivery::Unknown,
                    FailureStage::Send,
                    actl_l10n::trf!(
                        "scrcpy 会话中断,文字可能只输进去一部分,先截图看看:{e}",
                        "The scrcpy session broke; the text may have arrived in part. Take a screenshot first: {e}"
                    ),
                ))
            }
            Err(e) => Err(shell_error(e)),
        }
    }

    /// One key, through the session when there is one
    async fn send_key(&self, g: &mut Inner, code: u32) -> crate::error::Result<()> {
        Box::pin(self.act(g, Gesture::Key(code))).await.map(|_| ())
    }

    pub(crate) async fn type_text(
        &self,
        g: &mut Inner,
        text: &str,
        submit: bool,
        field: Option<&str>,
        outcome: &mut Outcome,
    ) -> crate::error::Result<String> {
        let field_verified = &mut outcome.field_verified;
        let device = self.ready_device(g).map_err(Error::preflight)?;
        self.ensure_unlocked_for(g, Feeds::Text).await.map_err(Error::preflight)?;
        let n = text.chars().count();
        *field_verified = (!text.is_empty()).then_some(false);
        // typing with nothing focused is swallowed without a word: the field (or at least a keyboard) is looked for
        // first. A screen without a tree can't say, so there the text is sent unchecked
        let before = match Box::pin(self.read_screen(g)).await {
            Ok(read) => match focus_of(&read.src) {
                Some(f) => Some(f),
                None if self.keyboard_shown(&device).await == Some(false) => {
                    return Err(Error::preflight(actl_l10n::tr!(
                        "没有输入框获得焦点(屏幕上也没有键盘),什么都没输;先点一下输入框再输入",
                        "No text field has focus (and no keyboard is up), nothing typed; tap a text field first"
                    )));
                }
                None => None,
            },
            Err(e) if no_tree(&e) => None,
            Err(e) => return Err(Error::preflight(e)),
        };
        check_field(field, before.as_ref()).map_err(Error::preflight)?;
        outcome.target = before.as_ref().map(|f| Box::new(f.target()));
        let into = before.as_ref().map(Focus::phrase_into).unwrap_or_default();
        self.send_text(g, &device, text).await?;
        // an app that refreshes its field as you type can swallow characters, and nothing reports it: the field is
        // read back, a missing end is typed again, and Enter isn't pressed on a text that doesn't match
        let field = self.verify_typed(g, &device, before.as_ref(), text).await;
        if !text.is_empty() {
            *field_verified = Some(matches!(field, Typed::Ok | Typed::Fixed(_)));
        }
        let visible = text.chars().any(|c| !c.is_control());
        let note = match field {
            Typed::Ok => String::new(),
            Typed::Unknown if visible => actl_l10n::tr!(
                "(无法读回输入框，请查看屏幕确认)",
                " (field contents could not be verified; inspect the screen)"
            )
            .into(),
            Typed::Unknown => String::new(),
            Typed::Fixed(k) => actl_l10n::trf!(
                "(第一次有 {k} 个字没输进去,已补上)",
                " ({k} characters were dropped the first time and typed again)"
            ),
            Typed::FocusChanged => {
                return Err(Error::readback(actl_l10n::tr!(
                    "输入后焦点已改变，请查看屏幕确认；未再输入或按回车",
                    "Focus changed after typing. Inspect the screen; no further keys or Enter were sent."
                )));
            }
            Typed::Mismatch(now) => {
                return Err(Error::readback(actl_l10n::trf!(
                    "输入了 {n} 个字符,但输入框里现在是「{now}」,和要输入的「{text}」对不上(App 可能吞掉了部分字符){};截图确认后再处理",
                    "Typed {n} characters, but the field now contains “{now}”, which doesn't match “{text}” (the app may have swallowed some characters){}; check with a screenshot before going on",
                    if submit { actl_l10n::tr!(",没有按回车", ", Enter not pressed") } else { "" }
                )));
            }
        };
        if submit {
            self.send_key(g, key::ENTER).await.map_err(|e| {
                if text.is_empty() {
                    return e;
                }
                Error::action(
                    Delivery::Sent,
                    FailureStage::Send,
                    actl_l10n::trf!("文字已输入{note},按回车失败:{e}", "Text typed{note}, pressing Enter failed: {e}"),
                )
            })?;
        }
        Ok(typed(n, &into, &note, submit))
    }

    /// Reads the field typing started in and judges what arrived; an end the app dropped is typed again
    async fn verify_typed(&self, g: &mut Inner, device: &Device, before: Option<&Focus>, text: &str) -> Typed {
        let Some(f) = before.filter(|f| !f.secure()) else { return Typed::Unknown };
        if !text.chars().any(|c| !c.is_control()) {
            return Typed::Unknown;
        }
        let before = f.value.as_str();
        let mut reads: Vec<String> = Vec::with_capacity(2);
        for _ in 0..2 {
            let now = match self.reread(g, f).await {
                Reread::Value(now, _) => now,
                Reread::Moved => return Typed::FocusChanged,
                Reread::Unreadable => return Typed::Unknown,
            };
            match judge(before, &now, text) {
                Some(t) => return t,
                None => reads.push(now),
            }
        }
        let Some(rest) = missing_suffix(before, &reads[0], &reads[1], text) else {
            return Typed::Mismatch(reads.pop().unwrap_or_default());
        };
        for c in rest.chars() {
            if self.send_text(g, device, &c.to_string()).await.is_err() {
                return Typed::Mismatch(reads.pop().unwrap_or_default());
            }
            tokio::time::sleep(REPAIR_GAP).await;
        }
        match self.reread(g, f).await {
            Reread::Moved => Typed::FocusChanged,
            Reread::Value(now, _) if newly_typed(before, &now, text) => Typed::Fixed(rest.chars().count()),
            Reread::Value(now, _) => Typed::Mismatch(now),
            Reread::Unreadable => Typed::Unknown,
        }
    }

    /// Replaces the text of the focused field (`replace: true`; empty `text` empties it), and presses Enter only
    /// once the field reads back as exactly `text`. The old text is selected and typed over, so until the new text
    /// arrives the old one is still there
    pub(crate) async fn replace_text(
        &self,
        g: &mut Inner,
        text: &str,
        submit: bool,
        field: Option<&str>,
        outcome: &mut Outcome,
    ) -> crate::error::Result<String> {
        let device = self.ready_device(g).map_err(Error::preflight)?;
        self.ensure_unlocked_for(g, Feeds::Text).await.map_err(Error::preflight)?;
        let read = match Box::pin(self.read_screen(g)).await {
            Ok(r) => r,
            Err(e) if no_tree(&e) => return Err(Error::preflight(no_tree_text())),
            Err(e) => return Err(Error::preflight(e)),
        };
        let focus = focus_of(&read.src);
        check_field(field, focus.as_ref()).map_err(Error::preflight)?;
        let field = match focus {
            Some(f) if f.secure() => {
                return Err(Error::preflight(actl_l10n::tr!(
                    "获得焦点的是密码框，读不出内容、核对不了，没有替换",
                    "The focused field is a password field: it can't be read back, so nothing was replaced"
                )));
            }
            Some(f) => f,
            None => {
                return Err(Error::preflight(actl_l10n::tr!(
                    "无法确认当前聚焦的是可读的普通输入框，没有替换文字；先点一下要替换的输入框",
                    "Couldn't identify a readable focused text field; no text was replaced. Tap the field you want to replace first"
                )));
            }
        };
        outcome.target = Some(Box::new(field.target()));
        let what = field.describe();
        let old = field.value.clone();
        if old != text {
            let not_submitted = if submit { actl_l10n::tr!("，没有按回车", ", Enter not pressed") } else { "" };
            if how(text) == How::Pasted && self.session(g).await.is_none() {
                // refused by `send_text` before anything is selected or deleted
                self.send_text(g, &device, text).await?;
            }
            if !old.is_empty() {
                self.select_all(g, &device, old.chars().count()).await?;
            }
            let after_select = |e: Error| {
                let message = actl_l10n::trf!(
                    "已选中原来的文字，但输入新文字失败（{e}）{not_submitted}；截图确认",
                    "The old text was selected, but sending the new text failed ({e}){not_submitted}; check with a screenshot"
                );
                if old.is_empty() {
                    e.with_message(message)
                } else {
                    Error::action(Delivery::Unknown, FailureStage::Send, message)
                }
            };
            if text.is_empty() {
                // nothing to type over the selection: it is deleted
                self.send_key(g, key::DEL).await.map_err(after_select)?;
            } else {
                self.send_text(g, &device, text).await.map_err(after_select)?;
            }
            let mut now = None;
            for _ in 0..READBACK_TRIES {
                match self.reread(g, &field).await {
                    Reread::Value(v, label) => {
                        // emptied: a field showing its hint in place of the text is empty
                        let v = if text.is_empty() && cleared(&v, &label) { String::new() } else { v };
                        let done = v == text;
                        now = Some(v);
                        if done {
                            break;
                        }
                    }
                    Reread::Moved | Reread::Unreadable => {
                        now = None;
                        break;
                    }
                }
            }
            match now {
                Some(v) if v == text => {}
                Some(v) => {
                    return Err(Error::readback(actl_l10n::trf!(
                        "替换后输入框里是「{v}」，和要替换成的「{text}」对不上{not_submitted}；截图确认后再处理",
                        "After the replacement the field holds “{v}”, which doesn't match “{text}”{not_submitted}; check with a screenshot before going on"
                    )));
                }
                None => {
                    return Err(Error::readback(actl_l10n::trf!(
                        "替换后读不回输入框{not_submitted}；截图确认",
                        "The field couldn't be read back after the replacement{not_submitted}; check with a screenshot"
                    )));
                }
            }
        }
        if submit {
            self.send_key(g, key::ENTER).await.map_err(|e| {
                let message = actl_l10n::trf!(
                    "已替换为「{text}」，按回车失败：{e}",
                    "Replaced the field with “{text}”, pressing Enter failed: {e}"
                );
                if old == text {
                    e.with_message(message)
                } else {
                    Error::action(Delivery::Sent, FailureStage::Send, message)
                }
            })?;
        }
        let delivery = if old != text || submit { Delivery::Sent } else { Delivery::NotSent };
        outcome.delivery = Some(delivery);
        outcome.field_verified = Some(true);
        Ok(replaced(text, submit, "", Some(&what)))
    }

    /// Selects the focused field's whole text: Ctrl+A, through the scrcpy session or `input keycombination`. A phone
    /// with neither (below Android 12, no session) gets the cursor moved to the end and `len` deletes instead, which
    /// leaves the field empty rather than selected: the same once the new text is typed
    async fn select_all(&self, g: &mut Inner, device: &Device, len: usize) -> crate::error::Result<()> {
        let live = match self.session(g).await {
            Some(s) => Some(s.keycode(key::A, key::META_CTRL).await),
            None => None,
        };
        match live {
            Some(Ok(())) => return Ok(()),
            Some(Err(e)) => {
                self.session_broke(g, &e).await;
                return Err(Error::action(Delivery::Unknown, FailureStage::Send, e));
            }
            None => {}
        }
        let sdk = g.info.as_ref().map_or(0, |i| i.sdk);
        let r = if sdk >= KEYCOMBINATION_SDK {
            device.keycombination(&[key::CTRL_LEFT, key::A]).await
        } else {
            // `input keyevent` takes several codes in one go
            let codes: Vec<u32> = std::iter::once(key::MOVE_END).chain(std::iter::repeat_n(key::DEL, len)).collect();
            device.keyevents(&codes).await
        };
        r.map_err(shell_error)
    }
}

/// What typing that went through says. `into`: [`Focus::phrase_into`] or empty; never holds the text typed
fn typed(n: usize, into: &str, note: &str, submit: bool) -> String {
    actl_l10n::trf!(
        "已输入 {n} 个字符{into}{note}{}",
        "Typed {n} characters{into}{note}{}",
        if submit { actl_l10n::tr!(",并按了回车", " and pressed Enter") } else { "" }
    )
}

/// What a replacement that went through says ([`Daemon::replace_text`])
/// `what`: the field in words ([`Focus::describe`]); `None` says just "the field"
pub(in crate::tools) fn replaced(text: &str, submit: bool, note: &str, what: Option<&str>) -> String {
    let n = text.chars().count();
    let what = what.unwrap_or(actl_l10n::tr!("输入框", "the field"));
    match (n, submit) {
        (0, true) => actl_l10n::trf!("已清空{what}{note}，并按了回车", "Emptied {what}{note} and pressed Enter"),
        (0, false) => actl_l10n::trf!("已清空{what}{note}", "Emptied {what}{note}"),
        (_, true) => actl_l10n::trf!(
            "已把{what}替换为 {n} 个字符{note}，并按了回车",
            "Replaced {what} with {n} characters{note} and pressed Enter"
        ),
        (_, false) => {
            actl_l10n::trf!("已把{what}替换为 {n} 个字符{note}", "Replaced {what} with {n} characters{note}")
        }
    }
}

/// The outcome of checking the field after typing
#[derive(Debug, PartialEq)]
pub(super) enum Typed {
    Ok,
    /// Can't be checked: no field was read, it is a password field, or the screen couldn't be read
    Unknown,
    /// The last few characters hadn't arrived and were typed again
    Fixed(usize),
    /// Doesn't match (what the field holds now)
    Mismatch(String),
    FocusChanged,
}

/// What one read of the field after typing says; `None`: neither right nor explained, read again
pub(super) fn judge(before: &str, now: &str, text: &str) -> Option<Typed> {
    if newly_typed(before, now, text) {
        return Some(Typed::Ok);
    }
    // an empty field's dump shows its hint as its text on older Androids: the hint is gone and the text is there
    if now == text && !before.contains(text) {
        return Some(Typed::Ok);
    }
    if typed_but_whitespace(before, now, text) {
        // the visible text arrived, but the field can't confirm the whitespace it was sent with
        return Some(Typed::Unknown);
    }
    if now.contains(text) && (now == before || !now.starts_with(before)) {
        // typing over a selection (a search field keeps its last search, selected) can't be told from the text
        // having been there, and reading again can't tell either: answered now
        return Some(Typed::Unknown);
    }
    None
}

/// Verification requires the entire requested insertion in the observed field. Existing digits or
/// an unrelated field changing cannot supply part of the evidence. Phone numbers may gain display spaces.
pub(in crate::tools) fn newly_typed(before: &str, now: &str, text: &str) -> bool {
    fn inserted(before: &str, now: &str, text: &str) -> bool {
        if text.is_empty() || now.len().checked_sub(before.len()) != Some(text.len()) {
            return false;
        }
        now.match_indices(text)
            .any(|(i, _)| before.get(..i) == Some(&now[..i]) && before.get(i..) == Some(&now[i + text.len()..]))
    }
    if text.bytes().all(|b| b.is_ascii_digit()) {
        let digits = |s: &str| s.split_whitespace().collect::<String>();
        inserted(&digits(before), &digits(now), text)
    } else {
        inserted(before, now, text)
    }
}

/// The text arrived, but not the whitespace it was sent with: a single-line field turns a line break into a space,
/// and leading or trailing whitespace can be dropped. [`newly_typed`] with all whitespace left out
pub(in crate::tools) fn typed_but_whitespace(before: &str, now: &str, text: &str) -> bool {
    let text = bare(text);
    !text.is_empty() && newly_typed(&bare(before), &bare(now), &text)
}

/// `s` without its whitespace
pub(in crate::tools) fn bare(s: &str) -> String {
    s.chars().filter(|c| !c.is_whitespace()).collect()
}

/// Repair only an observed append of the exact leading characters, stable across two fresh reads.
pub(in crate::tools) fn missing_suffix<'a>(before: &str, first: &str, second: &str, text: &'a str) -> Option<&'a str> {
    if !text.is_empty() && text.bytes().all(|b| b.is_ascii_digit()) {
        let strip_spaces = |s: &str| s.split_whitespace().collect::<String>();
        let first = strip_spaces(first);
        let second = strip_spaces(second);
        if first != second {
            return None;
        }
        return repairable_suffix(text, second.strip_prefix(&strip_spaces(before))?);
    }
    if first != second {
        return None;
    }
    repairable_suffix(text, second.strip_prefix(before)?)
}

/// A missing Enter or Tab can mean the first one already submitted or moved focus.
fn repairable_suffix<'a>(text: &'a str, observed: &str) -> Option<&'a str> {
    if observed.is_empty() || text.chars().any(char::is_control) {
        return None;
    }
    text.strip_prefix(observed).filter(|rest| !rest.is_empty() && !rest.chars().any(char::is_whitespace))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn field(kind: &str, label: &str, id: &str) -> Focus {
        Focus { id: id.into(), kind: kind.into(), value: "hunter2".into(), label: label.into(), origin: (0, 0) }
    }

    /// `field` names a field by part of its label or id, or by its kind; `password` and `secure` name any password
    /// field; case doesn't matter
    #[test]
    fn a_field_is_named_by_label_id_or_kind() {
        let email = field("TextField", "Email address", "com.app:id/login_email");
        assert!(email.is_named("email"));
        assert!(email.is_named("ADDRESS"));
        assert!(email.is_named("login_email"));
        assert!(email.is_named("textfield"));
        assert!(email.is_named(" Email "));
        assert!(!email.is_named("password"), "a plain field isn't a password field");
        assert!(!email.is_named("secure"));
        assert!(!email.is_named("Text"), "the kind has to be the whole word");
        assert!(!email.is_named(""));
        let pw = field(SECURE, "", "com.app:id/pw");
        assert!(pw.is_named("password"));
        assert!(pw.is_named("Secure"));
        assert!(pw.is_named("id/pw"));
        assert!(!pw.is_named("pw"), "under the minimum length");
        assert!(pw.is_named("SecureTextField"));
        assert!(!pw.is_named("email"));
        // a label that merely says "password" on a plain field is matched as a label, like any other part
        // password and secure are reserved for password fields: a plain field is never named by them
        assert!(!field("TextField", "Password hint", "").is_named("password"));
        assert!(!field("TextField", "", "com.app:id/show_password").is_named("password"));
        assert!(!field("TextField", "Secure code", "").is_named("secure"));
        // a password field can still be named by its label, id or kind
        let labelled = field(SECURE, "Password", "com.app:id/pin");
        assert!(labelled.is_named("pin") && labelled.is_named("id/pin") && labelled.is_named("PASSWORD"));
        assert!(!field("TextField", "ab", "").is_named("ab"), "too short to name anything");
    }

    /// Without `field` nothing is checked; with it the focused field has to match, and a field that can't be read
    /// isn't typed into blind
    #[test]
    fn the_focused_field_is_checked_before_typing() {
        actl_l10n::with_lang(actl_l10n::Lang::En, || {
            let email = field("TextField", "Email", "com.app:id/email");
            assert!(check_field(None, Some(&email)).is_ok());
            assert!(check_field(None, None).is_ok());
            assert!(check_field(Some(""), None).is_ok(), "an empty field is no field");
            assert!(check_field(Some("  "), Some(&email)).is_ok());
            assert!(check_field(Some("email"), Some(&email)).is_ok());
            let e = check_field(Some("password"), Some(&email)).unwrap_err();
            assert_eq!(
                e,
                "The focused field is “Email” (TextField), not “password”; nothing typed. Tap the field you mean first (android_tap_element), then type"
            );
            let pw = field(SECURE, "Password", "");
            let e = check_field(Some("email"), Some(&pw)).unwrap_err();
            assert!(e.starts_with("The focused field is the password field “Password”, not “email”"), "{e}");
            assert!(!e.contains("hunter2"), "{e}");
            let e = check_field(Some("em"), Some(&email)).unwrap_err();
            assert!(e.contains("at least 3 characters"), "{e}");
            let e = check_field(Some("password"), Some(&field("TextField", "Password hint", ""))).unwrap_err();
            assert!(e.contains("not “password”"), "{e}");
            let e = check_field(Some("email"), None).unwrap_err();
            assert!(e.contains("nothing typed") && e.contains("“email”"), "{e}");
        });
    }

    /// The result says where the text went, from the label, else the id's last part, else the kind; a password
    /// field is named but its value never appears
    #[test]
    fn the_result_names_the_field_and_never_echoes_a_secret() {
        actl_l10n::with_lang(actl_l10n::Lang::En, || {
            let into = |f: &Focus| typed(20, &f.phrase_into(), "", false);
            assert_eq!(
                into(&field(SECURE, "Password", "a:id/pw")),
                "Typed 20 characters into the password field “Password”"
            );
            assert_eq!(
                into(&field("TextField", "Email", "a:id/email")),
                "Typed 20 characters into “Email” (TextField)"
            );
            assert_eq!(
                into(&field("TextField", "", "com.app:id/login_email")),
                "Typed 20 characters into “login_email” (TextField)"
            );
            assert_eq!(into(&field("SearchField", "", "")), "Typed 20 characters into SearchField");
            assert_eq!(into(&field(SECURE, "", "")), "Typed 20 characters into the password field");
            // no field read: today's wording
            assert_eq!(typed(4, "", "", true), "Typed 4 characters and pressed Enter");
            let note = " (field contents could not be verified; inspect the screen)";
            let msg = typed(8, &field(SECURE, "Password", "").phrase_into(), note, false);
            assert_eq!(
                msg,
                "Typed 8 characters into the password field “Password” (field contents could not be verified; inspect the screen)"
            );
            assert!(!msg.contains("hunter2"));
            let what = field("TextField", "Email", "").describe();
            assert_eq!(replaced("abc", false, "", Some(&what)), "Replaced “Email” (TextField) with 3 characters");
            assert_eq!(replaced("", true, "", Some(&what)), "Emptied “Email” (TextField) and pressed Enter");
            assert_eq!(replaced("abc", true, "", None), "Replaced the field with 3 characters and pressed Enter");
            let target = field("TextField", "Email", "a:id/email").target();
            assert_eq!(
                (target.kind.as_str(), target.label.as_str(), target.id.as_str()),
                ("TextField", "Email", "a:id/email")
            );
        });
    }

    /// ASCII with line breaks is typed; one character outside it and the whole text is pasted
    #[test]
    fn only_printable_ascii_is_typed() {
        assert_eq!(how("hello world 123 !@#"), How::Typed);
        assert_eq!(how("two\nlines"), How::Typed);
        assert_eq!(how("caf\u{e9}"), How::Pasted);
        assert_eq!(how("故宫博物院"), How::Pasted);
        assert_eq!(how("a\tb"), How::Pasted);
    }

    /// What one read after typing says: arrived, arrived over a hint, can't tell, or read again
    #[test]
    fn a_read_after_typing_is_judged() {
        assert_eq!(judge("", "hello", "hello"), Some(Typed::Ok));
        assert_eq!(judge("ab", "abhello", "hello"), Some(Typed::Ok));
        // the hint ("Search") was what the empty field showed
        assert_eq!(judge("Search", "hello", "hello"), Some(Typed::Ok));
        // a line break became a space
        assert_eq!(judge("", "a b", "a\nb"), Some(Typed::Unknown));
        // typed over a selection holding the same text
        assert_eq!(judge("hello", "hello", "hello"), Some(Typed::Unknown));
        // the end is missing: read again, then repaired
        assert_eq!(judge("", "hel", "hello"), None);
    }

    /// A field emptied, read back from uiautomator's XML: with a hint attribute equal to the text (Android 8+), and on
    /// old Android, where the hint is shown as the text and there is no hint attribute, only a description
    #[test]
    fn an_emptied_field_showing_its_hint_reads_as_empty() {
        let read = |node: &str| {
            let xml = format!(
                r#"<hierarchy rotation="0"><node class="android.widget.FrameLayout" package="com.example" bounds="[0,0][1080,2400]">{node}</node></hierarchy>"#
            );
            let (src, _) = elements::Source::from_uiautomator(&xml, 2.625);
            let f = focus_of(&src).expect("a focused field");
            (f.value.clone(), f.label.clone())
        };
        // Android 8+: the dump has the hint, the value is empty already
        let (v, label) = read(
            r#"<node class="android.widget.EditText" resource-id="com.example:id/q" text="Search" hint="Search" focused="true" focusable="true" bounds="[40,200][1040,320]"/>"#,
        );
        assert_eq!((v.as_str(), label.as_str()), ("", "Search"));
        assert!(cleared(&v, &label));
        // old Android: the hint as the text, named by its description
        let (v, label) = read(
            r#"<node class="android.widget.EditText" resource-id="com.example:id/q" text="Search" content-desc="Search" focused="true" focusable="true" bounds="[40,200][1040,320]"/>"#,
        );
        assert_eq!(v, "Search");
        assert!(cleared(&v, &label), "the label left where the text was");
        // text that is still there isn't
        let (v, label) = read(
            r#"<node class="android.widget.EditText" resource-id="com.example:id/q" text="hello" hint="Search" focused="true" focusable="true" bounds="[40,200][1040,320]"/>"#,
        );
        assert!(!cleared(&v, &label));
    }

    /// The same field in the next read: by its id, or by where it is when it has none
    #[test]
    fn the_focused_field_is_told_from_another() {
        let f = |id: &str, y: i64| Focus {
            id: id.into(),
            kind: "TextField".into(),
            value: String::new(),
            label: String::new(),
            origin: (0, y),
        };
        assert!(f("app:id/q", 10).same_field(&f("app:id/q", 300)), "moved by the keyboard, the same field");
        assert!(!f("app:id/q", 10).same_field(&f("app:id/pw", 10)));
        assert!(f("", 10).same_field(&f("", 10)));
        assert!(!f("", 10).same_field(&f("", 80)));
        assert!(!f("", 10).same_field(&f("app:id/q", 10)));
    }
}
