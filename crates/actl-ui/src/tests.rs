use super::parse::{is_percentage, is_scroll_bar};
use super::uiautomator::{bounds_for_test, short_class_for_test};
use super::*;

/// Pixel-like phone: 1080x2400 at 420 dpi
const PIXEL_SCALE: f64 = 2.625;
/// 1080x2340 at 480 dpi
const XXHDPI: f64 = 3.0;
const PIXEL: ScreenSize = ScreenSize { width: 1080.0 / PIXEL_SCALE, height: 2400.0 / PIXEL_SCALE };
const PHONE: ScreenSize = ScreenSize { width: 360.0, height: 780.0 };
const PIXEL_LANDSCAPE: ScreenSize = ScreenSize { width: 2400.0 / PIXEL_SCALE, height: 1080.0 / PIXEL_SCALE };

const SETTINGS_HOME: &str = include_str!("../tests/fixtures/settings-home.xml");
const SETTINGS_NETWORK: &str = include_str!("../tests/fixtures/settings-network.xml");
const NOTES: &str = include_str!("../tests/fixtures/notes-app.xml");
const PERMISSION: &str = include_str!("../tests/fixtures/permission-dialog.xml");
const KEYBOARD: &str = include_str!("../tests/fixtures/chat-keyboard.xml");
const LOGIN: &str = include_str!("../tests/fixtures/login.xml");
const WEB: &str = include_str!("../tests/fixtures/webview.xml");
const LANDSCAPE: &str = include_str!("../tests/fixtures/landscape.xml");

/// Every Android sample with the scale and screen it was dumped at
const ANDROID: [(&str, f64, ScreenSize); 8] = [
    (SETTINGS_HOME, PIXEL_SCALE, PIXEL),
    (SETTINGS_NETWORK, XXHDPI, PHONE),
    (NOTES, XXHDPI, PHONE),
    (PERMISSION, XXHDPI, PHONE),
    (KEYBOARD, XXHDPI, PHONE),
    (LOGIN, XXHDPI, PHONE),
    (WEB, XXHDPI, PHONE),
    (LANDSCAPE, PIXEL_SCALE, PIXEL_LANDSCAPE),
];

/// The tree of a dump, as the daemon reads it (no rotation: Android coordinates need none)
fn android(xml: &str, scale: f64, screen: ScreenSize) -> Tree {
    Tree::of(&Source::from_uiautomator(xml, scale).0, screen)
}

fn phone(xml: &str) -> Tree {
    android(xml, XXHDPI, PHONE)
}

fn one<'a>(t: &'a Tree, text: &str) -> &'a Element {
    let found = find(&t.elements, text);
    assert_eq!(found.len(), 1, "{text}: {:?}", found.iter().map(|e| e.describe()).collect::<Vec<_>>());
    found[0]
}

fn labels(els: &[Element]) -> Vec<&str> {
    els.iter().map(|e| e.label.as_str()).collect()
}

// --- Android: uiautomator dumps ---

#[test]
fn settings_rows_are_cells_found_by_their_title_with_the_rows_bounds() {
    let t = android(SETTINGS_HOME, PIXEL_SCALE, PIXEL);
    let row = one(&t, "Network & internet");
    assert_eq!(row.kind, "Cell");
    // 1080 px wide, 357..588 px at 2.625 px per dp
    assert_eq!((row.center, row.size), ((206, 180), (411, 88)));
    assert!(row.in_scroll());
    assert_eq!(t.tap_point(row), TapPoint::Center((206.0, 180.0)));
    // the title isn't listed again under its row; the summary is, and tapping it lands in the row
    assert_eq!(t.elements.iter().filter(|e| e.label == "Network & internet").count(), 1);
    let summary = one(&t, "Mobile, Wi\u{2011}Fi, hotspot");
    assert_eq!(summary.kind, "StaticText");
    assert!(row.visible.contains((summary.center.0 as f64, summary.center.1 as f64)));
    // icons without a description, the bars' backgrounds and the list itself aren't listed
    assert!(t.elements.iter().all(|e| !matches!(e.kind.as_str(), "Image" | "StatusBar" | "ScrollView")));
    assert_eq!(t.elements.iter().filter(|e| e.kind == "Cell").count(), 9);
}

#[test]
fn a_row_cut_by_the_screen_edge_is_tapped_in_its_visible_part() {
    let t = android(SETTINGS_HOME, PIXEL_SCALE, PIXEL);
    let row = one(&t, "Wallpaper & style");
    // 2205 px down to the bottom edge (914 dp)
    assert_eq!(row.center, (206, 877));
    assert!(matches!(t.tap_point(row), TapPoint::Center(_)));
    // its summary reaches under the gesture bar, which takes the touches there
    match t.tap_point(one(&t, "Colors, themed icons, app grid")) {
        TapPoint::Moved { at, by } => {
            assert!(at.1 < 2337.0 / PIXEL_SCALE, "{at:?}");
            assert_eq!(by, actl_l10n::tr!("系统栏", "the system bar"));
        }
        other => panic!("{other:?}"),
    }
}

#[test]
fn a_row_toggling_its_switch_is_that_switch() {
    let t = phone(SETTINGS_NETWORK);
    let airplane = one(&t, "Airplane mode");
    assert_eq!((airplane.kind.as_str(), airplane.value.as_str()), ("Switch", "0"));
    assert_eq!(airplane.state.checked, Some(false));
    assert_eq!(airplane.size, (360, 77), "the whole row");
    assert_eq!(airplane.describe(), r#"Switch "Airplane mode" unchecked @(180,392) 360x77"#);
    // the switch inside it isn't listed apart from it; its id now selects the row
    for id in ["switch_widget", "android:id/switch_widget"] {
        let by_id = find_matching(&t.elements, Selector { id: Some(id), ..Selector::default() });
        assert_eq!(labels(&by_id.into_iter().cloned().collect::<Vec<_>>()), ["Airplane mode"], "{id}");
    }
}

#[test]
fn a_switch_tapped_by_itself_is_listed_by_its_id() {
    let t = phone(SETTINGS_NETWORK);
    assert_eq!(one(&t, "Mobile data").kind, "Cell");
    let sw = find_matching(&t.elements, Selector { id: Some("switchWidget"), ..Selector::default() });
    assert_eq!(sw.len(), 1);
    assert_eq!(sw[0].describe(), r#"Switch id="switchWidget" checked @(318,470) 56x32"#);
    // also by the full id, and by the short id as the text an agent saw in the description
    let full = Selector { id: Some("com.android.settings:id/switchWidget"), ..Selector::default() };
    assert_eq!(find_matching(&t.elements, full).len(), 1);
    assert_eq!(one(&t, "switchWidget").kind, "Switch");
}

#[test]
fn the_toolbar_and_its_title_are_a_navigation_bar() {
    let t = phone(SETTINGS_NETWORK);
    let bar: Vec<Element> = find_matching(&t.elements, Selector { kind: Some("NavigationBar"), ..Selector::default() })
        .into_iter()
        .cloned()
        .collect();
    assert_eq!(labels(&bar), ["Network & internet"]);
    let up = one(&t, "Navigate up");
    assert_eq!(up.kind, "Button");
    assert!(!up.in_scroll());
}

#[test]
fn toolbar_actions_cards_and_bottom_navigation() {
    let t = phone(NOTES);
    for (text, kind) in [("Search", "Button"), ("More options", "Button"), ("Groceries", "Cell"), ("Reminders", "Tab")]
    {
        assert_eq!(one(&t, text).kind, kind, "{text}");
    }
    // "Notes" is the toolbar title and a tab: the kind tells them apart
    assert_eq!(find(&t.elements, "Notes").len(), 2);
    let tab = find_matching(&t.elements, Selector { text: "Notes", kind: Some("Tab"), ..Selector::default() });
    assert_eq!(tab.len(), 1);
    assert!(tab[0].state.selected);
    assert_eq!(tab[0].describe(), r#"Tab "Notes" selected @(60,738) 120x84"#);
    // the tab's own label text isn't listed again
    assert_eq!(t.elements.iter().filter(|e| e.label == "Reminders").count(), 1);
}

#[test]
fn an_unlabelled_icon_button_is_listed_by_its_short_id() {
    let t = phone(NOTES);
    let fab = one(&t, "fab");
    assert_eq!((fab.kind.as_str(), fab.id.as_str()), ("Button", "com.example.notes:id/fab"));
    assert_eq!(fab.describe(), r#"Button id="fab" @(320,644) 52x52"#);
    assert_eq!(filter(&t.elements, "fab").len(), 1, "filtering looks at the short id too");
    // the id isn't shown, nor matched as text, where there is text
    let card = one(&t, "Groceries");
    assert_eq!(short_id(&card.id), "note_card");
    assert!(!card.describe().contains("note_card"));
    assert!(find(&t.elements, "note_card").is_empty());
}

#[test]
fn a_card_under_the_bottom_navigation_is_tapped_above_it() {
    let t = phone(NOTES);
    let gift = one(&t, "Gift ideas");
    // 1986..2280 px; the bar starts at 2088 px (696 dp)
    match t.tap_point(gift) {
        TapPoint::Moved { at, by } => {
            assert!(at.1 < 696.0 && at.1 >= 662.0, "{at:?}");
            assert_eq!(by, "Notes");
        }
        other => panic!("{other:?}"),
    }
    assert_eq!(t.tap_point(one(&t, "Mum: scarf")), TapPoint::Covered { by: "Notes".into() });
    // the bar's own tabs, and the cards clear of it, are tapped at their centre
    assert!(matches!(t.tap_point(one(&t, "Settings")), TapPoint::Center(_)));
    assert!(matches!(t.tap_point(one(&t, "Workout")), TapPoint::Center(_)));
}

#[test]
fn a_permission_prompt_covers_the_app_behind_it() {
    let (src, _) = Source::from_uiautomator(PERMISSION, XXHDPI);
    // listed topmost first: drawn above the app all the same
    let packages: Vec<&str> = src.roots.iter().map(|r| r.package.as_str()).collect();
    assert_eq!(packages, ["com.example.maps", "com.android.permissioncontroller"]);
    let t = Tree::of(&src, PHONE);
    let alert = t.alert().expect("the prompt");
    assert_eq!(alert.label, "Allow Maps to access this device\u{2019}s location?");
    for b in ["While using the app", "Only this time", "Don\u{2019}t allow"] {
        assert!(matches!(t.tap_point(one(&t, b)), TapPoint::Center(_)), "{b}");
    }
    // everything of the app is behind the modal window, also where the panel doesn't reach
    for b in ["Directions", "My location", "Search here"] {
        assert!(matches!(t.tap_point(one(&t, b)), TapPoint::Covered { .. }), "{b}: {:?}", t.tap_point(one(&t, b)));
    }
    // the prompt's message isn't listed twice
    assert_eq!(find(&t.elements, &alert.label).len(), 1);
    // the search box's hint is its label, not what was typed
    let search = one(&t, "Search here");
    assert_eq!((search.kind.as_str(), search.value.as_str()), ("TextField", ""));
}

#[test]
fn an_alert_dialog_without_a_known_panel_is_still_an_alert() {
    let xml = r#"<hierarchy rotation="0">
      <node class="android.widget.FrameLayout" package="com.example" bounds="[0,0][1080,2340]">
        <node class="android.widget.Button" text="Behind" clickable="true" package="com.example" bounds="[0,2000][1080,2200]"/>
      </node>
      <node class="android.widget.FrameLayout" package="com.example" bounds="[90,900][990,1400]">
        <node class="android.widget.TextView" resource-id="com.example:id/alertTitle" text="Delete note?" package="com.example" bounds="[150,950][900,1050]"/>
        <node class="android.widget.Button" resource-id="android:id/button1" text="Delete" clickable="true" package="com.example" bounds="[700,1250][950,1380]"/>
      </node>
    </hierarchy>"#;
    let t = phone(xml);
    assert_eq!(t.alert().map(|a| a.label.as_str()), Some("Delete note?"));
    assert!(matches!(t.tap_point(one(&t, "Delete")), TapPoint::Center(_)));
    assert!(matches!(t.tap_point(one(&t, "Behind")), TapPoint::Covered { .. }));
    assert_eq!(t.elements.iter().filter(|e| e.label == "Delete note?").count(), 1);
}

#[test]
fn the_keyboard_covers_what_is_under_it_and_the_field_is_focused() {
    let t = phone(KEYBOARD);
    let kb: Vec<&Element> = t.elements.iter().filter(|e| e.kind == "Keyboard").collect();
    assert_eq!(kb.len(), 1, "listed without text, so a caller can tell the keyboard is up");
    assert_eq!(kb[0].describe(), "Keyboard @(180,624) 360x312");
    assert_eq!(t.elements.iter().filter(|e| e.kind == "Key").count(), 5);
    let field = one(&t, "Message");
    assert_eq!((field.kind.as_str(), field.value.as_str()), ("TextField", ""));
    assert!(field.state.focused);
    assert_eq!(field.describe(), r#"TextField "Message" focused @(154,439) 279x45"#);
    assert_eq!(field_values(&t.elements), Some(vec![String::new()]));
    assert_eq!(t.tap_point(one(&t, "Emoji")), TapPoint::Covered { by: actl_l10n::tr!("键盘", "the keyboard").into() });
    assert!(matches!(t.tap_point(one(&t, "Send")), TapPoint::Center(_)));
    assert!(matches!(t.tap_point(one(&t, "q")), TapPoint::Center(_)));
}

#[test]
fn input_methods_are_known_by_package() {
    for pkg in
        ["com.samsung.android.honeyboard", "com.touchtype.swiftkey", "org.example.inputmethod.foo", "com.x.keyboard"]
    {
        let xml = format!(
            r#"<hierarchy><node class="android.widget.FrameLayout" package="{pkg}" bounds="[0,1500][1080,2340]"/></hierarchy>"#
        );
        let (src, _) = Source::from_uiautomator(&xml, XXHDPI);
        assert_eq!(src.roots[0].kind, "Keyboard", "{pkg}");
    }
}

#[test]
fn a_login_form_with_a_password_field() {
    let t = phone(LOGIN);
    let email = one(&t, "Email");
    assert_eq!((email.kind.as_str(), email.value.as_str()), ("TextField", "alice@example.com"));
    let pw = one(&t, "Password");
    assert_eq!((pw.kind.as_str(), pw.value.as_str()), ("SecureTextField", "\u{2022}".repeat(8).as_str()));
    assert!(pw.state.password);
    assert_eq!(field_values(&t.elements), None, "a form with a password can't be checked");
    // what was typed doesn't count as shown on the screen
    assert!(find_shown(&t.elements, "alice@example.com").is_empty());
    let remember = one(&t, "Remember me");
    assert_eq!((remember.kind.as_str(), remember.value.as_str()), ("CheckBox", "1"));
    assert!(remember.describe().ends_with("checked @(110,373) 179x40"), "{}", remember.describe());
    let google = one(&t, "Continue with Google");
    assert!(!google.state.enabled);
    assert!(google.describe().contains(" disabled @"), "{}", google.describe());
    assert_eq!(one(&t, "Sign in").kind, "Button");
    assert_eq!(one(&t, "Forgot password?").kind, "StaticText");
}

#[test]
fn a_web_page_has_links_and_a_loading_bar() {
    let t = phone(WEB);
    assert!(t.loading, "a progress bar without text is taken for loading");
    assert_eq!(one(&t, "Docs \u{2013} Example").kind, "WebView");
    for (text, kind) in [("Download", "Link"), ("Read the guide", "Link"), ("Accept cookies", "Button")] {
        let e = one(&t, text);
        assert_eq!(e.kind, kind, "{text}");
        assert!(e.in_scroll(), "{text} is in the page");
    }
    // the link's text isn't listed apart from it
    assert_eq!(t.elements.iter().filter(|e| e.label == "Read the guide").count(), 1);
    // an input of the page without any text or id is still there to type into
    assert!(t.elements.iter().any(|e| e.kind == "TextField" && e.label.is_empty() && e.in_scroll()));
    let url = one(&t, "example.com/docs");
    assert_eq!(url.describe(), r#"TextField "example.com/docs" @(172,57) 243x40"#);
}

#[test]
fn a_landscape_dump_is_in_landscape_coordinates_already() {
    let (src, rotation) = Source::from_uiautomator(LANDSCAPE, PIXEL_SCALE);
    assert_eq!(rotation, Some(Rotation::TopToLeft));
    let view = View { screen: PIXEL_LANDSCAPE, rotation };
    let t = Tree::of(&src, view);
    let play = one(&t, "Play");
    // 1131..1269 x 471..609 px, at the middle of a 914x411 dp screen: nothing rotated
    assert_eq!(play.center, (457, 206));
    assert_eq!(t.tap_point(play), TapPoint::Center((457.0, 206.0)));
    // the rotation changes nothing
    let unrotated = Tree::of(&src, PIXEL_LANDSCAPE);
    let centers = |t: &Tree| t.elements.iter().map(|e| e.center).collect::<Vec<_>>();
    assert_eq!(centers(&t), centers(&unrotated));
    assert_eq!(one(&t, "Playback position").kind, "Slider");
    assert_eq!(one(&t, "Exit full screen").center, (880, 38));
}

#[test]
fn rotations_and_their_absence() {
    let rot = |r: &str| Source::from_uiautomator(&format!(r#"<hierarchy rotation="{r}"/>"#), 1.0).1;
    assert_eq!(
        ["0", "1", "2", "3"].map(rot),
        [Some(Rotation::Portrait), Some(Rotation::TopToLeft), Some(Rotation::UpsideDown), Some(Rotation::TopToRight)]
    );
    assert_eq!(rot("4"), None);
    assert_eq!(Source::from_uiautomator("<hierarchy/>", 1.0).1, None);
}

#[test]
fn every_android_sample_reads_whole_and_writes_back_the_same() {
    for (xml, scale, screen) in ANDROID {
        let (src, _) = Source::from_uiautomator(xml, scale);
        assert!(!src.incomplete && !src.roots.is_empty());
        assert_eq!(Source::from_xml(&src.to_xml()), src, "the debug format keeps ids, packages and states");
        let t = Tree::of(&src, screen);
        assert!(!t.elements.is_empty());
        let inside = |e: &Element| e.center.0 >= 0 && e.center.1 >= 0;
        assert!(t.elements.iter().all(|e| inside(e) && (e.center.0 as f64) <= screen.width), "{xml:.80}");
    }
}

#[test]
fn texts_ids_and_states_are_mapped() {
    let xml = r#"<hierarchy><node class="android.widget.TextView" text=" Title " content-desc="Heading: Title"
        resource-id="com.example:id/title" package="com.example" selected="true" bounds="[0,0][300,90]"/></hierarchy>"#;
    let (src, _) = Source::from_uiautomator(xml, 3.0);
    let n = &src.roots[0];
    assert_eq!((n.label.as_str(), n.name.as_str(), n.value.as_str()), ("Title", "Heading: Title", ""));
    assert_eq!((n.id.as_str(), n.package.as_str()), ("com.example:id/title", "com.example"));
    assert!(n.state.selected && n.state.enabled && n.state.checked.is_none());
    assert_eq!(n.frame, Rect { x: 0.0, y: 0.0, w: 100.0, h: 30.0 });
    let e = &Tree::of(&src, PHONE).elements[0];
    assert_eq!(e.describe(), r#"StaticText "Title" desc="Heading: Title" selected @(50,15) 100x30"#);
    // the description alone is the label
    let only_desc =
        r#"<hierarchy><node class="android.widget.ImageView" content-desc="Logo" bounds="[0,0][90,90]"/></hierarchy>"#;
    let (src, _) = Source::from_uiautomator(only_desc, 3.0);
    assert_eq!((src.roots[0].label.as_str(), src.roots[0].name.as_str()), ("Logo", ""));
}

#[test]
fn classes_map_onto_kinds() {
    let kind = |class: &str, extra: &str| {
        let xml = format!(r#"<hierarchy><node class="{class}" {extra} bounds="[0,0][90,90]"/></hierarchy>"#);
        Source::from_uiautomator(&xml, 1.0).0.roots[0].kind.clone()
    };
    for (class, extra, want) in [
        ("android.widget.Button", "", "Button"),
        ("com.google.android.material.button.MaterialButton", "", "Button"),
        ("android.widget.ImageButton", "", "Button"),
        ("android.widget.TextView", "", "StaticText"),
        ("androidx.appcompat.widget.AppCompatTextView", "", "StaticText"),
        ("android.widget.EditText", "", "TextField"),
        ("android.widget.AutoCompleteTextView", "", "TextField"),
        ("android.widget.EditText", r#"password="true""#, "SecureTextField"),
        ("android.widget.SearchView$SearchAutoComplete", "", "SearchField"),
        ("android.widget.ImageView", "", "Image"),
        ("android.widget.ImageView", r#"clickable="true""#, "Button"),
        ("android.widget.Switch", r#"checkable="true""#, "Switch"),
        ("androidx.appcompat.widget.SwitchCompat", "", "Switch"),
        ("android.widget.ToggleButton", "", "Switch"),
        ("android.widget.CheckBox", "", "CheckBox"),
        ("android.widget.CheckedTextView", "", "CheckBox"),
        ("android.widget.RadioButton", "", "RadioButton"),
        ("android.widget.ProgressBar", "", "ActivityIndicator"),
        ("android.widget.ProgressBar", r#"text="40%""#, "ProgressBar"),
        ("android.widget.SeekBar", "", "Slider"),
        ("androidx.recyclerview.widget.RecyclerView", "", "ScrollView"),
        ("android.widget.ListView", "", "ScrollView"),
        ("android.widget.HorizontalScrollView", "", "ScrollView"),
        ("androidx.viewpager.widget.ViewPager", "", "ScrollView"),
        ("android.widget.GridView", "", "ScrollView"),
        ("android.widget.FrameLayout", r#"scrollable="true""#, "ScrollView"),
        ("android.webkit.WebView", "", "WebView"),
        ("android.view.View", "", "Other"),
        ("android.view.ViewGroup", "", "Other"),
        ("android.widget.LinearLayout", "", "Other"),
        ("android.view.View", r#"clickable="true""#, "Button"),
        ("android.view.View", r#"checkable="true""#, "Switch"),
        ("androidx.appcompat.widget.Toolbar", "", "NavigationBar"),
        ("com.google.android.material.bottomnavigation.BottomNavigationView", "", "TabBar"),
        ("android.widget.NumberPicker", "", "NumberPicker"),
        ("android.widget.FrameLayout", r#"resource-id="com.example:id/action_bar_container""#, "NavigationBar"),
        ("android.widget.FrameLayout", r#"resource-id="com.example:id/toolbar""#, "NavigationBar"),
        ("android.widget.TextView", r#"resource-id="android:id/action_bar_title""#, "StaticText"),
        ("android.widget.FrameLayout", r#"resource-id="com.example:id/bottom_nav""#, "TabBar"),
        ("android.view.View", r#"resource-id="android:id/statusBarBackground""#, "StatusBar"),
        ("android.view.View", r#"resource-id="android:id/navigationBarBackground""#, "StatusBar"),
        (
            "android.widget.FrameLayout",
            r#"resource-id="com.android.systemui:id/status_bar_container" package="com.android.systemui""#,
            "StatusBar",
        ),
        ("android.widget.LinearLayout", r#"resource-id="android:id/parentPanel""#, "Alert"),
        ("android.widget.FrameLayout", r#"package="com.android.permissioncontroller""#, "Alert"),
        ("android.widget.FrameLayout", r#"package="com.google.android.inputmethod.latin""#, "Keyboard"),
    ] {
        assert_eq!(kind(class, extra), want, "{class} {extra}");
    }
}

#[test]
fn a_clickable_row_takes_its_first_text_not_its_buttons() {
    let xml = r#"<hierarchy><node class="android.widget.LinearLayout" clickable="true" bounds="[0,0][1080,200]">
        <node class="android.widget.Button" text="Remove" clickable="true" bounds="[800,50][1000,150]"/>
        <node class="android.widget.ImageView" bounds="[0,50][100,150]"/>
        <node class="android.widget.TextView" text="Alice" bounds="[120,40][700,100]"/>
        <node class="android.widget.TextView" text="Online" bounds="[120,100][700,160]"/>
      </node></hierarchy>"#;
    let t = phone(xml);
    let row = one(&t, "Alice");
    assert_eq!((row.kind.as_str(), row.size), ("Cell", (360, 67)));
    assert_eq!(one(&t, "Remove").kind, "Button");
    assert_eq!(one(&t, "Online").kind, "StaticText");
}

#[test]
fn ids_classes_and_bounds_helpers() {
    assert_eq!(short_id("com.android.settings:id/title"), "title");
    assert_eq!(short_id("android:id/content"), "content");
    assert_eq!(short_id("plain"), "plain");
    assert_eq!(short_class_for_test("android.widget.SearchView$SearchAutoComplete"), "SearchAutoComplete");
    assert_eq!(short_class_for_test("com.example.Outer$1"), "Outer");
    assert_eq!(short_class_for_test("Button"), "Button");
    assert_eq!(bounds_for_test("[30,60][330,90]", 3.0), Rect { x: 10.0, y: 20.0, w: 100.0, h: 10.0 });
    for bad in ["", "[1,2][3]", "[5,5][1,1]", "nonsense"] {
        assert_eq!(bounds_for_test(bad, 3.0), Rect::default(), "{bad}");
    }
    // a bad scale is taken as 1
    let (src, _) = Source::from_uiautomator(r#"<hierarchy><node bounds="[0,0][10,10]"/></hierarchy>"#, 0.0);
    assert_eq!(src.roots[0].frame.w, 10.0);
}

#[test]
fn a_cut_or_too_deep_dump_keeps_what_came() {
    let cut = &NOTES[..NOTES.find("Trip plan").expect("the second card")];
    let (src, _) = Source::from_uiautomator(cut, XXHDPI);
    assert!(src.incomplete);
    assert!(src.nodes().any(|n| n.label == "Groceries"));
    let deep = format!(
        "<hierarchy>{}<node text=\"deep\" bounds=\"[0,0][9,9]\"/>{}<node text=\"after\" bounds=\"[0,0][9,9]\"/></hierarchy>",
        "<node bounds=\"[0,0][9,9]\">".repeat(2000),
        "</node>".repeat(2000)
    );
    let (src, _) = Source::from_uiautomator(&deep, 1.0);
    assert!(src.incomplete);
    // as deep as is read still fits the stack when laid out
    assert_eq!(Tree::of(&src, PHONE).elements.len(), 1);
    assert!(src.nodes().all(|n| n.label != "deep"));
    assert_eq!(src.roots.last().map(|n| n.label.as_str()), Some("after"));
}

#[test]
fn keyguard_message_is_read_from_systemui() {
    let xml = r#"<hierarchy><node class="android.widget.FrameLayout" package="com.android.systemui" bounds="[0,0][1080,2340]">
        <node class="android.widget.TextView" resource-id="com.android.systemui:id/bouncer_message_area" text="Wrong PIN" package="com.android.systemui" bounds="[100,500][980,600]"/>
        <node class="android.widget.TextView" resource-id="com.android.systemui:id/bouncer_secondary_message_area" text="Try again in 30 seconds" package="com.android.systemui" bounds="[100,600][980,700]"/>
        <node class="android.widget.EditText" resource-id="com.android.systemui:id/pinEntry" password="true" package="com.android.systemui" bounds="[100,800][980,900]"/>
      </node></hierarchy>"#;
    let t = phone(xml);
    assert_eq!(keyguard_message(&t.elements).as_deref(), Some("Wrong PIN · Try again in 30 seconds"));
    assert_eq!(keyguard_message(&phone(LOGIN).elements), None);
    // the same id in an app is not the keyguard's
    let app = xml.replace("com.android.systemui\"", "com.example\"");
    assert_eq!(keyguard_message(&phone(&app).elements), None);
}

/// A SystemUI status bar window and navigation bar window, as they sit over every app
const SYSTEM_BARS: &str = r#"<node class="android.widget.FrameLayout" package="com.android.systemui" bounds="[0,0][1080,96]">
        <node class="android.widget.FrameLayout" resource-id="com.android.systemui:id/status_bar_container" package="com.android.systemui" bounds="[0,0][1080,96]">
          <node class="android.widget.TextView" text="12:30" resource-id="com.android.systemui:id/clock" package="com.android.systemui" bounds="[40,10][200,86]"/>
        </node>
      </node>
      <node class="android.widget.FrameLayout" package="com.android.systemui" resource-id="com.android.systemui:id/navigation_bar_frame" bounds="[0,2200][1080,2340]">
        <node class="android.widget.ImageView" content-desc="Back" clickable="true" package="com.android.systemui" bounds="[100,2200][300,2340]"/>
      </node>"#;

/// The reviewer's case: a SystemUI keypad key with an id no list knows, next to the launcher's window
const MIXED_KEYPAD: &str = r#"<hierarchy rotation="0">
      <node class="android.widget.FrameLayout" package="com.miui.home" bounds="[0,0][1080,2400]">
        <node class="android.widget.TextView" text="Clock" package="com.miui.home" clickable="true" bounds="[0,100][300,300]"/>
      </node>
      <node class="android.widget.FrameLayout" package="com.android.systemui" bounds="[0,0][1080,2400]">
        <node class="android.widget.Button" text="1" resource-id="com.android.systemui:id/oem_pad_1" package="com.android.systemui" clickable="true" bounds="[100,1300][300,1500]"/>
      </node>
    </hierarchy>"#;

fn uia(xml: &str) -> Source {
    Source::from_uiautomator(xml, 1.0).0
}

/// The lock screen is told from SystemUI's keyguard ids; SystemUI without them, alone, still looks like it
#[test]
fn the_keyguard_looks_likely_from_its_ids_or_system_ui_alone() {
    use KeyguardLook::*;
    let keyguard = r#"<hierarchy><node class="android.widget.FrameLayout" package="com.android.systemui" bounds="[0,0][1080,2340]">
        <node class="android.widget.FrameLayout" resource-id="com.android.systemui:id/keyguard_pin_view" package="com.android.systemui" bounds="[0,1000][1080,2340]">
          <node class="android.widget.Button" text="1" resource-id="com.android.systemui:id/key1" clickable="true" package="com.android.systemui" bounds="[100,1100][300,1300]"/>
        </node>
      </node></hierarchy>"#;
    for typing in [true, false] {
        assert_eq!(keyguard_look(&uia(keyguard), "com.example", typing), Likely);
        // a vendor bouncer, a lone PIN field
        let pin = r#"<hierarchy><node class="android.widget.EditText" resource-id="com.android.systemui:id/pinEntry" password="true" package="com.android.systemui" bounds="[0,0][900,90]"/></hierarchy>"#;
        assert_eq!(keyguard_look(&uia(pin), "", typing), Likely);
        // an OEM keyguard whose ids aren't known: SystemUI content and no app window
        let oem = r#"<hierarchy><node class="android.widget.FrameLayout" package="com.android.systemui" bounds="[0,0][1080,2340]">
            <node class="android.widget.Button" text="1" resource-id="com.android.systemui:id/oem_pad_1" clickable="true" package="com.android.systemui" bounds="[100,1100][300,1300]"/>
          </node></hierarchy>"#;
        assert_eq!(keyguard_look(&uia(oem), "com.example", typing), Likely);
        // the shade is SystemUI too
        let shade = r#"<hierarchy><node class="android.widget.FrameLayout" package="com.android.systemui" bounds="[0,0][1080,2340]">
            <node class="android.widget.TextView" text="Wi-Fi" resource-id="com.android.systemui:id/tile_label" package="com.android.systemui" bounds="[0,100][300,200]"/>
          </node></hierarchy>"#;
        assert_eq!(keyguard_look(&uia(shade), "com.example", typing), Likely);
        assert_eq!(keyguard_look(&uia(""), "com.example", typing), Unclear, "nothing read");
        // the same ids in an app are the app's
        let app = keyguard.replace("com.android.systemui\"", "com.example\"");
        let want = if typing { Unclear } else { App };
        assert_eq!(keyguard_look(&uia(&app), "com.example", typing), want, "no focused field to type into");
    }
}

/// Fails closed: a mixed tree, a vendor keyguard package, a field of another package or a read cut short is no app
#[test]
fn an_app_on_screen_takes_positive_evidence() {
    use KeyguardLook::*;
    // the reviewer's case: neither text nor touch
    for typing in [true, false] {
        for fg in ["com.miui.home", "", "com.example"] {
            assert_ne!(keyguard_look(&uia(MIXED_KEYPAD), fg, typing), App, "{fg} {typing}");
        }
    }
    // a normal app with the status bar, the navigation bar and the keyboard up, its own field focused
    let with_bars = KEYBOARD.replace("</hierarchy>", &format!("{SYSTEM_BARS}</hierarchy>"));
    let src = uia(&with_bars);
    assert!(!src.incomplete);
    assert_eq!(keyguard_look(&src, "com.example.chat", true), App);
    assert_eq!(keyguard_look(&src, "com.example.chat", false), App);
    // the phone names another app in front: the field isn't its
    assert_eq!(keyguard_look(&src, "com.example.other", true), Unclear);
    assert_eq!(keyguard_look(&src, "", true), Unclear, "no foreground: no evidence");
    // a heads-up notification (SystemUI content beyond the bars) over the app
    let heads_up = KEYBOARD.replace(
        "</hierarchy>",
        r#"<node class="android.widget.FrameLayout" package="com.android.systemui" bounds="[0,96][1080,400]"><node class="android.widget.TextView" text="New message" package="com.android.systemui" bounds="[40,120][1000,200]"/></node></hierarchy>"#,
    );
    assert_eq!(keyguard_look(&uia(&heads_up), "com.example.chat", true), Unclear);
    assert_eq!(keyguard_look(&uia(&heads_up), "com.example.chat", false), Unclear);
    // cut short
    let cut = &with_bars[..with_bars.len() - "</hierarchy>".len()];
    assert!(uia(cut).incomplete);
    assert_eq!(keyguard_look(&uia(cut), "com.example.chat", true), Unclear);
    assert_eq!(keyguard_look(&uia(cut), "com.example.chat", false), Unclear);
    // the focused field is another package's (an overlay, a vendor keyguard in an unlisted package)
    let vendor = r#"<hierarchy rotation="0">
      <node class="android.widget.FrameLayout" package="com.example" bounds="[0,0][1080,2400]">
        <node class="android.widget.Button" text="Go" package="com.example" clickable="true" bounds="[40,400][400,520]"/>
      </node>
      <node class="android.widget.FrameLayout" package="com.vendor.guard" bounds="[0,0][1080,2400]">
        <node class="android.widget.EditText" resource-id="com.vendor.guard:id/code" password="true" focused="true" package="com.vendor.guard" bounds="[40,800][1040,900]"/>
      </node>
    </hierarchy>"#;
    assert_eq!(keyguard_look(&uia(vendor), "com.example", true), Unclear);
    // named in front itself, it is only caught by the system UI it brings along (a scrim, a clock)
    let with_scrim = vendor.replace(
        "</hierarchy>",
        r#"<node class="android.widget.FrameLayout" package="com.android.systemui" bounds="[0,0][1080,2400]"><node class="android.widget.TextView" text="12:30" resource-id="com.android.systemui:id/big_clock" package="com.android.systemui" bounds="[40,200][1000,400]"/></node></hierarchy>"#,
    );
    assert_eq!(keyguard_look(&uia(&with_scrim), "com.vendor.guard", true), Unclear);
    assert_eq!(keyguard_look(&uia(&with_scrim), "com.vendor.guard", false), Unclear);
    // the vendor keyguard alone, the phone naming the app beneath it
    let alone = r#"<hierarchy rotation="0"><node class="android.widget.FrameLayout" package="com.vendor.guard" bounds="[0,0][1080,2400]">
        <node class="android.widget.EditText" resource-id="com.vendor.guard:id/code" password="true" focused="true" package="com.vendor.guard" bounds="[40,800][1040,900]"/>
      </node></hierarchy>"#;
    assert_eq!(keyguard_look(&uia(alone), "com.example", true), Unclear);
    assert_eq!(keyguard_look(&uia(alone), "com.example", false), Unclear);
    // a vendor package that names itself a lock screen is taken for one
    let named = alone.replace("com.vendor.guard", "com.vendor.lockscreen");
    assert_eq!(keyguard_look(&uia(&named), "com.vendor.lockscreen", true), Likely);
    // both the app's field and another package's focused: the text could go to either
    let both = vendor.replace(
        r#"clickable="true" bounds="[40,400][400,520]"/>"#,
        r#"clickable="true" bounds="[40,400][400,520]"/><node class="android.widget.EditText" focused="true" package="com.example" bounds="[40,200][1040,320]"/>"#,
    );
    assert_eq!(keyguard_look(&uia(&both), "com.example", true), Unclear);
}

/// What uiautomator prints when it fails, nothing, or output cut off between windows: not a screen without elements
#[test]
fn a_failed_or_cut_read_is_incomplete() {
    for xml in [
        "",
        "ERROR: null root node returned by UiTestAutomationBridge.",
        r#"<hierarchy rotation="0">"#,
        "<hierarchy></hierarchy>",
        r#"<hierarchy rotation="0"><node bounds="[0,0][9,9]"/>"#,
    ] {
        assert!(Source::from_uiautomator(xml, 1.0).0.incomplete, "{xml:?}");
    }
    // `uiautomator dump /dev/tty` appends a line after the XML
    let tty = format!("{SETTINGS_HOME}UI hierchary dumped to: /dev/tty\n");
    assert!(!Source::from_uiautomator(&tty, PIXEL_SCALE).0.incomplete);
}

#[test]
fn a_check_box_with_its_own_text_in_a_clickable_area_keeps_it() {
    let xml = r#"<hierarchy><node class="android.widget.LinearLayout" clickable="true" bounds="[0,0][1080,2340]">
        <node class="android.widget.TextView" text="Sign in" bounds="[60,200][1000,300]"/>
        <node class="android.widget.CheckBox" text="Remember me" checkable="true" checked="false" resource-id="com.example:id/remember" bounds="[60,400][600,500]"/>
      </node></hierarchy>"#;
    let t = phone(xml);
    let cb = one(&t, "Remember me");
    assert_eq!((cb.kind.as_str(), cb.state.checked), ("CheckBox", Some(false)));
    assert_eq!(one(&t, "Sign in").kind, "StaticText");
}

#[test]
fn a_password_node_of_any_class_never_shows_its_text_as_a_label() {
    for class in ["com.android.keyguard.PasswordTextView", "android.widget.TextView", "android.widget.EditText"] {
        let xml = format!(
            r#"<hierarchy><node class="{class}" text="hunter2" password="true" bounds="[0,0][900,90]"/></hierarchy>"#
        );
        let (src, _) = Source::from_uiautomator(&xml, 3.0);
        let n = &src.roots[0];
        assert_eq!((n.kind.as_str(), n.label.as_str()), ("SecureTextField", ""), "{class}");
        assert!(field_values(&Tree::of(&src, PHONE).elements).is_none(), "{class}");
    }
}

#[test]
fn look_alike_classes_and_packages() {
    let kind = |class: &str, pkg: &str| {
        let xml = format!(
            r#"<hierarchy><node class="{class}" package="{pkg}" text="hi" bounds="[0,0][90,90]"/></hierarchy>"#
        );
        Source::from_uiautomator(&xml, 1.0).0.roots[0].kind.clone()
    };
    for switcher in ["android.widget.ViewSwitcher", "android.widget.TextSwitcher", "android.widget.ImageSwitcher"] {
        assert_ne!(kind(switcher, "com.example"), "Switch", "{switcher}");
    }
    assert_eq!(kind("com.google.android.material.materialswitch.MaterialSwitch", "com.example"), "Switch");
    assert_eq!(kind("androidx.appcompat.widget.AppCompatSpinner", "com.example"), "Button");
    // an app whose name has "keyboard" in it is no input method
    assert_eq!(kind("android.widget.Button", "com.example.keyboardshop"), "Button");
}

#[test]
fn the_system_navigation_bar_is_above_an_apps_dialog() {
    let xml = r#"<hierarchy>
      <node class="android.widget.FrameLayout" package="com.android.systemui" resource-id="com.android.systemui:id/navigation_bar_frame" bounds="[0,2200][1080,2340]">
        <node class="android.widget.ImageView" content-desc="Back" clickable="true" package="com.android.systemui" bounds="[100,2200][300,2340]"/>
      </node>
      <node class="android.widget.FrameLayout" package="com.example" bounds="[0,0][1080,2200]">
        <node class="android.widget.Button" text="Behind" clickable="true" package="com.example" bounds="[0,1800][1080,1900]"/>
      </node>
      <node class="android.widget.FrameLayout" package="com.example" bounds="[90,900][990,1400]">
        <node class="android.widget.LinearLayout" resource-id="android:id/parentPanel" package="com.example" bounds="[90,900][990,1400]">
          <node class="android.widget.TextView" resource-id="android:id/alertTitle" text="Delete?" package="com.example" bounds="[150,950][900,1050]"/>
        </node>
      </node>
    </hierarchy>"#;
    let t = phone(xml);
    assert!(matches!(t.tap_point(one(&t, "Back")), TapPoint::Center(_)), "{:?}", t.tap_point(one(&t, "Back")));
    assert!(matches!(t.tap_point(one(&t, "Behind")), TapPoint::Covered { .. }));
}

#[test]
fn a_row_is_labelled_by_its_text_before_an_icons_description() {
    let xml = r#"<hierarchy><node class="android.widget.LinearLayout" clickable="true" bounds="[0,0][1080,200]">
        <node class="android.widget.ImageView" content-desc="Profile picture" bounds="[0,50][100,150]"/>
        <node class="android.widget.TextView" text="Alice" bounds="[120,40][700,100]"/>
      </node></hierarchy>"#;
    assert_eq!(one(&phone(xml), "Alice").kind, "Cell");
}

// --- tap points, occlusion and queries on the XCUITest-style debug format ---

const SCREEN: ScreenSize = ScreenSize { width: 430.0, height: 932.0 };

#[test]
fn alert_buttons_are_not_covered_by_their_own_alert() {
    let xml = r#"<XCUIElementTypeApplication type="XCUIElementTypeApplication" x="0" y="0" width="430" height="932">
        <XCUIElementTypeAlert type="XCUIElementTypeAlert" label="Turn on location" x="55" y="404" width="320" height="149">
          <XCUIElementTypeButton type="XCUIElementTypeButton" label="Cancel" x="219" y="488" width="140" height="49"/>
          <XCUIElementTypeOther type="XCUIElementTypeOther" x="55" y="404" width="320" height="149"/>
        </XCUIElementTypeAlert>
    </XCUIElementTypeApplication>"#;
    let t = parse_tree(xml, SCREEN);
    let cancel = t.elements.iter().find(|e| e.label == "Cancel").unwrap();
    assert!(matches!(t.tap_point(cancel), TapPoint::Center(_)));
}

#[test]
fn tap_point_reports_fully_covered() {
    let xml = r#"<XCUIElementTypeApplication type="XCUIElementTypeApplication" x="0" y="0" width="430" height="932">
        <XCUIElementTypeScrollView type="XCUIElementTypeScrollView" x="0" y="0" width="430" height="932">
          <XCUIElementTypeButton type="XCUIElementTypeButton" label="Underneath" x="100" y="500" width="100" height="40"/>
        </XCUIElementTypeScrollView>
        <XCUIElementTypeOther type="XCUIElementTypeOther" x="0" y="450" width="430" height="200">
          <XCUIElementTypeStaticText type="XCUIElementTypeStaticText" label="Overlay" x="10" y="460" width="60" height="20"/>
        </XCUIElementTypeOther>
    </XCUIElementTypeApplication>"#;
    let t = parse_tree(xml, SCREEN);
    let b = t.elements.iter().find(|e| e.label == "Underneath").unwrap();
    assert_eq!(t.tap_point(b), TapPoint::Covered { by: "Overlay".into() });
}

#[test]
fn full_screen_offscreen_and_textless_elements_are_dropped() {
    let xml = r#"<XCUIElementTypeApplication type="XCUIElementTypeApplication" label="App" x="0" y="0" width="430" height="932">
        <XCUIElementTypeOther type="XCUIElementTypeOther" label="Everything" x="0" y="0" width="430" height="932"/>
        <XCUIElementTypeButton type="XCUIElementTypeButton" label="Next page" x="500" y="100" width="60" height="60"/>
        <XCUIElementTypeButton type="XCUIElementTypeButton" label="Zero width" x="10" y="100" width="0" height="60"/>
        <XCUIElementTypeButton type="XCUIElementTypeButton" x="10" y="200" width="60" height="60"/>
        <XCUIElementTypeButton type="XCUIElementTypeButton" label="Half out" x="100" y="-20" width="100" height="60"/>
        <XCUIElementTypeButton type="XCUIElementTypeButton" label="Same" x="10" y="300" width="60" height="60">
          <XCUIElementTypeStaticText type="XCUIElementTypeStaticText" label="Same" x="10" y="300" width="60" height="60"/>
        </XCUIElementTypeButton>
        <XCUIElementTypeOther type="XCUIElementTypeOther" name="label-view" label="label-view" x="10" y="400" width="60" height="60"/>
    </XCUIElementTypeApplication>"#;
    let els = parse(xml, SCREEN);
    assert_eq!(labels(&els), ["Half out", "Same"]);
    // the centre of the part on the screen
    assert_eq!(els[0].center, (150, 20));
}

#[test]
fn scroll_bars_are_dropped_in_any_language() {
    let xml = r#"<XCUIElementTypeApplication type="XCUIElementTypeApplication" x="0" y="0" width="393" height="852">
        <XCUIElementTypeOther type="XCUIElementTypeOther" label="Vertikaler Rollbalken, 1 Seite" value="0&#160;%" x="363" y="100" width="30" height="700"/>
        <XCUIElementTypeOther type="XCUIElementTypeOther" label="Akku" value="80 %" x="10" y="100" width="60" height="120"/>
    </XCUIElementTypeApplication>"#;
    assert_eq!(labels(&parse(xml, ScreenSize { width: 393.0, height: 852.0 })), ["Akku"]);
}

#[test]
fn percentages_in_several_locales() {
    for v in ["0%", "73%", "100 %", "0\u{a0}%", "0\u{202f}%", "%40"] {
        assert!(is_percentage(v), "{v:?}");
    }
    for v in ["", "%", "1", "Seite 1 von 2", "50% off", "1,5 %"] {
        assert!(!is_percentage(v), "{v:?}");
    }
    let screen = (393.0, 852.0);
    assert!(!is_scroll_bar("Other", "Akku", "80 %", (60.0, 120.0), screen), "too wide for a scroll bar");
    assert!(!is_scroll_bar("Slider", "Lautstärke", "50 %", (300.0, 30.0), screen), "only Other");
    assert!(is_scroll_bar("Other", "Barre de défilement verticale, 1 page", "0\u{202f}%", (30.0, 700.0), screen));
    assert!(!is_scroll_bar("Other", "Download", "40 %", (350.0, 6.0), screen), "a thin progress strip stays");
    assert!(!is_scroll_bar("Other", "Download", "40 %", (120.0, 30.0), screen), "a short one too");
}

#[test]
fn close_to_tolerates_small_drift_only() {
    let t = android(SETTINGS_HOME, PIXEL_SCALE, PIXEL);
    let mut moved = t.clone();
    for e in &mut moved.elements {
        e.center.1 += 2;
    }
    assert!(t.close_to(&moved, 2));
    assert!(!t.close_to(&moved, 1));
    moved.elements.pop();
    assert!(!t.close_to(&moved, 2));
}

#[test]
fn still_along_ignores_values_and_the_other_axis() {
    let t = android(SETTINGS_HOME, PIXEL_SCALE, PIXEL);
    let mut carousel = t.clone();
    carousel.elements[0].value = "page 2".into();
    carousel.elements[0].center.0 += 100;
    assert!(t.still_along(&carousel, true, 3));
    assert!(!t.still_along(&carousel, false, 3));
    let mut scrolled = t.clone();
    scrolled.elements[0].center.1 += 10;
    assert!(!t.still_along(&scrolled, true, 3));
}

#[test]
fn a_list_that_stopped_is_still_though_cells_came_and_went() {
    let tree = |rows: &[(&str, i64)]| {
        let cells: String = rows
            .iter()
            .map(|(l, y)| {
                format!(
                    r#"<XCUIElementTypeButton type="XCUIElementTypeButton" label="{l}" x="20" y="{y}" width="390" height="44"/>"#
                )
            })
            .collect();
        parse_tree(
            &format!(
                r#"<XCUIElementTypeApplication type="XCUIElementTypeApplication" label="A" x="0" y="0" width="430" height="932">{cells}</XCUIElementTypeApplication>"#
            ),
            View { screen: SCREEN, rotation: None },
        )
    };
    let a = tree(&[("General", 100), ("Accessibility", 150), ("Wallpaper", 200), ("Camera", 250), ("Search", 300)]);
    // one cell more at the bottom edge, the rest where they were: stopped
    let b = tree(&[
        ("General", 100),
        ("Accessibility", 150),
        ("Wallpaper", 200),
        ("Camera", 250),
        ("Search", 300),
        ("StandBy", 850),
    ]);
    assert!(b.still_along_common(&a, true, 3));
    assert!(!b.still_along(&a, true, 3), "the strict check waits for the same list");
    // still moving
    let c = tree(&[("Accessibility", 120), ("Wallpaper", 170), ("Camera", 220), ("Search", 270), ("StandBy", 320)]);
    assert!(!c.still_along_common(&a, true, 3));
    // too little in common to tell
    let d = tree(&[("Wallpaper", 200), ("x", 400), ("y", 450), ("z", 500), ("w", 550), ("v", 600)]);
    assert!(!d.still_along_common(&a, true, 3));
}

#[test]
fn long_text_and_ids_are_clipped_in_description() {
    let e = Element {
        kind: "Button".into(),
        label: "long".repeat(50),
        name: format!("Open.{}", "X".repeat(100)),
        ..Default::default()
    };
    let d = e.describe();
    assert!(d.contains("(200 characters)") || d.contains("(共 200 字)"), "{d}");
    assert!(d.chars().count() < 200, "{d}");
    assert_eq!(filter(std::slice::from_ref(&e), "longlong").len(), 1, "filtering still uses the whole text");
    let icon =
        Element { kind: "Button".into(), id: format!("com.example:id/{}", "x".repeat(100)), ..Default::default() };
    assert!(icon.describe().chars().count() < 90, "{}", icon.describe());
}

#[test]
fn filter_matches_type_but_find_does_not() {
    let t = phone(LOGIN);
    assert_eq!(filter(&t.elements, "securetextfield").len(), 1);
    assert!(find(&t.elements, "SecureTextField").is_empty());
}

#[test]
fn find_prefers_exact_over_substring() {
    let t = android(SETTINGS_HOME, PIXEL_SCALE, PIXEL);
    let names = |v: Vec<&Element>| v.into_iter().map(|e| e.label.clone()).collect::<Vec<_>>();
    assert_eq!(names(find(&t.elements, "Apps")), ["Apps"]);
    assert_eq!(names(find(&t.elements, "vibration")), ["Sound & vibration"]);
    assert!(find(&t.elements, "Nothing like this").is_empty());
}

#[test]
fn find_shown_ignores_text_typed_into_fields() {
    let els = vec![
        Element {
            kind: "TextView".into(),
            label: "pork recipe".into(),
            value: "pork recipe".into(),
            ..Default::default()
        },
        Element { kind: "SearchField".into(), label: "Search".into(), value: "pork".into(), ..Default::default() },
    ];
    assert!(find_shown(&els, "pork").is_empty());
    assert_eq!(find_shown(&els, "Search").len(), 1);
    let mut more = els.clone();
    more.push(Element { kind: "StaticText".into(), label: "Braised pork".into(), ..Default::default() });
    assert_eq!(find_shown(&more, "pork")[0].label, "Braised pork");
}

#[test]
fn field_values_skip_password_forms() {
    let field = |kind: &str, v: &str| Element { kind: kind.into(), value: v.into(), ..Default::default() };
    assert_eq!(field_values(&[field("SearchField", "museum")]), Some(vec!["museum".to_owned()]));
    assert_eq!(field_values(&[field("TextField", "me"), field("SecureTextField", "••")]), None);
}

#[test]
fn loading_indicator_and_alert_are_reported() {
    let xml = r#"<XCUIElementTypeApplication type="XCUIElementTypeApplication" x="0" y="0" width="430" height="932">
        <XCUIElementTypeActivityIndicator type="XCUIElementTypeActivityIndicator" x="200" y="450" width="30" height="30"/>
        <XCUIElementTypeAlert type="XCUIElementTypeAlert" label="Allow notifications?" x="55" y="390" width="320" height="173"/>
    </XCUIElementTypeApplication>"#;
    let t = parse_tree(xml, SCREEN);
    assert!(t.loading);
    assert_eq!(t.alert().unwrap().label, "Allow notifications?");
    assert!(!phone(LOGIN).loading);
}

#[test]
fn selector_combines_kind_id_and_match_mode() {
    let el = |kind: &str, label: &str, id: &str| Element {
        kind: kind.into(),
        label: label.into(),
        id: format!("com.example:id/{id}"),
        value: if kind == "SearchField" { label.into() } else { String::new() },
        ..Default::default()
    };
    let els = vec![
        el("StaticText", "Search", "title_search"),
        el("SearchField", "Search", "field_search"),
        el("Button", "Search", "btn_search"),
        el("Button", "Search history", "btn_history"),
    ];
    let ids = |v: Vec<&Element>| v.into_iter().map(|e| short_id(&e.id).to_owned()).collect::<Vec<_>>();
    let sel = |text, kind, id, mode| Selector { text, kind, id, mode };
    assert_eq!(ids(find_matching(&els, sel("Search", Some("button"), None, MatchMode::Auto))), ["btn_search"]);
    assert_eq!(
        ids(find_matching(&els, sel("Search", Some("XCUIElementTypeButton"), None, MatchMode::Contains))),
        ["btn_search", "btn_history"]
    );
    assert_eq!(
        ids(find_matching(&els, sel("Search", Some("xcuielementtypebutton"), None, MatchMode::Exact))),
        ["btn_search"]
    );
    // a multi-byte kind crossing the prefix's length must not panic
    assert!(find_matching(&els, sel("Search", Some("这是一个很长的中文类型名"), None, MatchMode::Auto)).is_empty());
    assert_eq!(ids(find_matching(&els, sel("", None, Some("field_search"), MatchMode::Auto))), ["field_search"]);
    assert_eq!(
        ids(find_matching(&els, sel("", None, Some("com.example:id/btn_history"), MatchMode::Auto))),
        ["btn_history"]
    );
    assert!(find_matching(&els, sel("history", Some("Button"), None, MatchMode::Exact)).is_empty());
    // find_shown_matching still excludes typed text inside an editable field
    assert!(find_shown_matching(&els, sel("Search", Some("SearchField"), None, MatchMode::Auto)).is_empty());
    // without a resource id (the XCUITest-style format) the id is the name
    let named = Element { kind: "Button".into(), label: "Go".into(), name: "go.button".into(), ..Default::default() };
    assert_eq!(find_matching(std::slice::from_ref(&named), sel("", None, Some("go.button"), MatchMode::Auto)).len(), 1);
}

#[test]
fn the_description_names_the_kind_text_and_state() {
    let e = Element {
        kind: "Button".into(),
        label: "Display".into(),
        name: "Display settings".into(),
        center: (215, 676),
        size: (390, 53),
        ..Default::default()
    };
    assert_eq!(e.describe(), r#"Button "Display" desc="Display settings" @(215,676) 390x53"#);
    let field = Element { kind: "TextField".into(), label: "Name".into(), value: "Ada".into(), ..Default::default() };
    assert_eq!(field.describe_text(), r#"TextField "Name" value="Ada""#);
}

// --- the XCUITest-style source format ---

#[test]
fn a_source_written_as_xml_reads_back_the_same() {
    let xml = r#"<XCUIElementTypeApplication type="XCUIElementTypeApplication" label="A" x="0" y="0" width="430" height="932">
        <XCUIElementTypeButton type="XCUIElementTypeButton" label="a &amp; b" name="line&#10;two" x="1.5" y="2" width="3" height="4"/>
    </XCUIElementTypeApplication>"#;
    let src = Source::from_xml(xml);
    assert!(!src.incomplete && src.roots.len() == 1);
    assert_eq!(Source::from_xml(&src.to_xml()), src);
    assert_eq!(src.roots[0].children[0].name, "line\ntwo");
}

/// XML cut off keeps what came, nested as it was, and says it is incomplete; a node's kind is its `type`, or its tag
#[test]
fn a_cut_source_keeps_what_came() {
    let src = Source::from_xml(
        r#"<App label=" a "><XCUIElementTypeButton type="XCUIElementTypeCell" label="b"/><Text label="c">"#,
    );
    assert!(src.incomplete);
    let kinds: Vec<(&str, &str)> = src.nodes().map(|n| (n.kind.as_str(), n.label.as_str())).collect();
    assert_eq!(kinds, [("App", "a"), ("Cell", "b"), ("Text", "c")]);
    assert_eq!(src.roots[0].children.len(), 2);
    assert!(!Source::from_xml("<App><B/></App>").incomplete);
}

/// Deeper than any real tree: not read (and said so), so a hostile one can't run the stack out
#[test]
fn a_source_too_deep_is_cut() {
    let xml = "<A>".repeat(2000) + "<B label=\"deep\"/>" + &"</A>".repeat(2000) + "<C label=\"after\"/>";
    let src = Source::from_xml(&xml);
    assert!(src.incomplete);
    assert_eq!(src.nodes().count(), 513);
    assert!(src.nodes().all(|n| n.label != "deep"));
    assert_eq!(src.roots.last().map(|n| n.label.as_str()), Some("after"));
}

#[test]
fn orientation_helpers() {
    assert_eq!(Rotation::from_degrees(90.0), Some(Rotation::TopToRight));
    assert_eq!(Rotation::from_degrees(-90.0), Some(Rotation::TopToLeft));
    assert_eq!(Rotation::from_degrees(45.0), None);
    assert_eq!(Rotation::from_android(1), Some(Rotation::TopToLeft));
    assert_eq!(Rotation::from_android(7), None);
    let p = ScreenSize { width: 360.0, height: 780.0 };
    assert_eq!(Rotation::TopToLeft.orient(p), ScreenSize { width: 780.0, height: 360.0 });
    assert_eq!(Rotation::Portrait.orient(ScreenSize { width: 780.0, height: 360.0 }), p);
    assert_eq!(Rotation::TopToLeft.to_portrait((10.0, 20.0), p), (340.0, 10.0));
}
