//! [`Source`] and the XCUITest-style XML: the compact debug format samples are written in (`debug … --out`) and
//! tests are written with. Android's own fields (resource id, package, states) are written as extra attributes, so
//! a sample of an Android tree reads back the same

use std::fmt::Write;

use super::*;
use quick_xml::{XmlVersion, events::Event};

/// Nodes deeper than this aren't read (the read is marked incomplete): real trees are under 100 levels, and without
/// a limit the recursion could run out of stack
pub(super) const MAX_DEPTH: usize = 512;

/// The state attributes written and read, with how each is set on [`State`]
const FLAGS: [&str; 7] = [CLICKABLE, LONG_CLICKABLE, SELECTED, FOCUSED, SCROLLABLE, PASSWORD, DISABLED];
const CLICKABLE: &str = "clickable";
const LONG_CLICKABLE: &str = "long-clickable";
const SELECTED: &str = "selected";
const FOCUSED: &str = "focused";
const SCROLLABLE: &str = "scrollable";
const PASSWORD: &str = "password";
const DISABLED: &str = "disabled";
const CHECKED: &str = "checked";
const RESOURCE_ID: &str = "resource-id";
const PACKAGE: &str = "package";
const TRUE: &str = "true";

impl Node {
    /// Itself and all its descendants, in preorder (the XML's order)
    pub fn nodes(&self) -> impl Iterator<Item = &Node> {
        preorder(vec![self])
    }

    /// The first label among itself and its descendants, not looking into clickable descendants (their text is
    /// theirs: a row's switch, a button in a row)
    pub(super) fn first_label(&self) -> Option<&str> {
        self.first_where(&|_| true)
    }

    /// As [`Self::first_label`], skipping images' descriptions
    pub(super) fn first_text(&self) -> Option<&str> {
        self.first_where(&|n| n.kind != super::kind::IMAGE)
    }

    fn first_where(&self, ok: &dyn Fn(&Node) -> bool) -> Option<&str> {
        if !self.label.is_empty() && ok(self) {
            return Some(&self.label);
        }
        self.children.iter().filter(|c| !c.state.clickable).find_map(|c| c.first_where(ok))
    }
}

fn preorder(mut stack: Vec<&Node>) -> impl Iterator<Item = &Node> {
    std::iter::from_fn(move || {
        let n = stack.pop()?;
        stack.extend(n.children.iter().rev());
        Some(n)
    })
}

impl Source {
    /// All nodes, in preorder
    pub fn nodes(&self) -> impl Iterator<Item = &Node> {
        preorder(self.roots.iter().rev().collect())
    }

    /// The XCUITest-style XML (`XCUIElementType…` tags with `type`, `label`, `name`, `value`, `x`, `y`, `width`,
    /// `height`, and optionally `resource-id`, `package`, `checked` and the state flags). The kind is `type`, else the
    /// tag name. Cut off or broken XML keeps what was read and is marked incomplete
    pub fn from_xml(xml: &str) -> Self {
        let mut reader = quick_xml::Reader::from_str(xml);
        let mut src = Source::default();
        // nodes not closed yet
        let mut open: Vec<Node> = Vec::new();
        // levels skipped for being too deep and not closed yet
        let mut skipped = 0usize;
        let attach = |src: &mut Source, open: &mut Vec<Node>, n: Node| match open.last_mut() {
            Some(p) => p.children.push(n),
            None => src.roots.push(n),
        };
        loop {
            let (e, empty) = match reader.read_event() {
                Ok(Event::Start(e)) => (e, false),
                Ok(Event::Empty(e)) => (e, true),
                Ok(Event::End(_)) => {
                    if skipped > 0 {
                        skipped -= 1;
                    } else if let Some(n) = open.pop() {
                        attach(&mut src, &mut open, n);
                    }
                    continue;
                }
                Ok(Event::Eof) => {
                    src.incomplete |= !open.is_empty();
                    break;
                }
                Err(e) => {
                    warn_parse_error(reader.buffer_position(), &e);
                    src.incomplete = true;
                    break;
                }
                Ok(_) => continue,
            };
            if skipped > 0 || open.len() >= MAX_DEPTH {
                src.incomplete = true;
                skipped += usize::from(!empty);
                continue;
            }
            let mut attr: std::collections::HashMap<String, String> = std::collections::HashMap::new();
            for a in e.attributes().flatten() {
                let k = a.key.as_ref().to_owned();
                let v = a.normalized_value(XmlVersion::Implicit1_0).map(|c| c.into_owned()).unwrap_or_default();
                attr.insert(k, v);
            }
            let text = |k: &str| attr.get(k).map(|s| s.trim().to_owned()).unwrap_or_default();
            let num = |k: &str| attr.get(k).and_then(|s| s.parse::<f64>().ok()).unwrap_or(0.0);
            let kind = attr.get("type").cloned().unwrap_or_else(|| e.name().as_ref().to_owned());
            let flag = |k: &str| attr.get(k).is_some_and(|v| v == TRUE);
            let state = State {
                clickable: flag(CLICKABLE),
                long_clickable: flag(LONG_CLICKABLE),
                enabled: !flag(DISABLED),
                checked: attr.get(CHECKED).map(|v| v == TRUE),
                selected: flag(SELECTED),
                focused: flag(FOCUSED),
                scrollable: flag(SCROLLABLE),
                password: flag(PASSWORD),
            };
            let n = Node {
                kind: kind.strip_prefix("XCUIElementType").unwrap_or(&kind).to_owned(),
                label: text("label"),
                name: text("name"),
                value: text("value"),
                id: text(RESOURCE_ID),
                package: text(PACKAGE),
                state,
                frame: Rect { x: num("x"), y: num("y"), w: num("width"), h: num("height") },
                children: Vec::new(),
            };
            if empty {
                attach(&mut src, &mut open, n);
            } else {
                open.push(n);
            }
        }
        // what was left open, with what it holds
        while let Some(n) = open.pop() {
            attach(&mut src, &mut open, n);
        }
        src
    }

    /// As the XCUITest-style XML ([`Self::from_xml`] reads back the same tree)
    pub fn to_xml(&self) -> String {
        let mut out = String::from("<?xml version=\"1.0\" encoding=\"UTF-8\"?>");
        for r in &self.roots {
            write_node(&mut out, r, 0);
        }
        out
    }
}

fn write_node(out: &mut String, n: &Node, depth: usize) {
    let kind = &n.kind;
    let _ = write!(out, "<XCUIElementType{kind} type=\"XCUIElementType{kind}\"");
    for (k, v) in
        [("label", &n.label), ("name", &n.name), ("value", &n.value), (RESOURCE_ID, &n.id), (PACKAGE, &n.package)]
    {
        if !v.is_empty() {
            let _ = write!(out, " {k}=\"");
            esc(v, out);
            out.push('"');
        }
    }
    let st = n.state;
    let on = [st.clickable, st.long_clickable, st.selected, st.focused, st.scrollable, st.password, !st.enabled];
    for (k, _) in FLAGS.iter().zip(on).filter(|(_, on)| *on) {
        let _ = write!(out, " {k}=\"{TRUE}\"");
    }
    if let Some(c) = st.checked {
        let _ = write!(out, " {CHECKED}=\"{c}\"");
    }
    let f = n.frame;
    let _ = write!(out, " x=\"{}\" y=\"{}\" width=\"{}\" height=\"{}\"", f.x, f.y, f.w, f.h);
    // no deeper than `from_xml` reads
    if n.children.is_empty() || depth + 1 >= MAX_DEPTH {
        out.push_str("/>");
        return;
    }
    out.push('>');
    for c in &n.children {
        write_node(out, c, depth + 1);
    }
    let _ = write!(out, "</XCUIElementType{kind}>");
}

/// An attribute value: newline, carriage return and tab are the only control characters XML 1.0 allows, written as
/// character references (written as they are they would be read as spaces); the others are dropped
fn esc(s: &str, out: &mut String) {
    for c in s.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\n' | '\r' | '\t' => {
                let _ = write!(out, "&#{};", c as u32);
            }
            c if (c as u32) < 0x20 => {}
            c => out.push(c),
        }
    }
}

/// A parse error halfway: what was parsed is still used, but it is logged, or "element not found" would look real
pub(super) fn warn_parse_error(at: u64, e: &quick_xml::Error) {
    tracing::warn!(
        "{}",
        actl_l10n::log_trf!(
            "元素树 XML 解析出错（位置 {at}），只用了前面的部分：{e}",
            "Error parsing the element tree XML (at {at}), only the part before it is used: {e}"
        )
    );
}
