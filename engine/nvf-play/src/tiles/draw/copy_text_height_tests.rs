//! #8916: a mod's `hudtemplates.xml` may make a HUD text template a rect with texts of its
//! own. The texts inside the engine's copies of it get their measured height like any mod's
//! text, so what the file places by them stands right in the frame the words change. The
//! layouts here are made up for the test, with places, sizes and an arrangement of their own.

use super::*;
use bevy::ecs::system::SystemState;
use fnv_ui::MemSource;

/// Font 3: every glyph 10 wide, a line 30 high.
fn with_fonts(test: impl FnOnce(&mut FontKit<'_>)) {
    let mut world = World::new();
    let mut fonts = TileFonts::default();
    fonts.faces.insert(3, Face { font: font(), image: Some((Handle::default(), Vec2::ONE)), vector: None });
    world.insert_resource(fonts);
    world.init_resource::<Assets<Image>>();
    let mut state = SystemState::<FontKit>::new(&mut world);
    test(&mut state.get_mut(&mut world).unwrap());
}

fn font() -> Font {
    plain_font(30.0, 10.0)
}

/// The prompt's HUD with the engine's copies of `template`.
fn hud(template: &str) -> Ui {
    let source = MemSource::default().with("hud.xml", &format!(r#"
        <menu name="HUDMainMenu">
            <template name="template_justify_center_text">{template}</template>
            <rect name="Info"><width>320</width><height>80</height></rect>
        </menu>
    "#));
    let mut ui = Ui::new();
    ui.load_menu(&source, "hud.xml").unwrap();
    fnv_game::ui_hud::build(&mut ui);
    ui.update();
    ui
}

/// A label kept on a middle line by half its height and a mark under it; the label is set
/// narrow when a hidden probe beside it needs more than a line. So the probe's height sets
/// the label's wrap width, that its height, and that both places.
const NESTED: &str = r#"
    <rect name="justify_center_text">
        <text name="Probe"><font>3</font><visible>0</visible><wrapwidth>130</wrapwidth>
            <string><copy src="parent()" trait="string"/></string>
        </text>
        <text name="Label"><font>3</font>
            <string><copy src="parent()" trait="string"/></string>
            <wrapwidth>
                <copy>310</copy>
                <onlyif><copy src="sibling(Probe)" trait="height"/><lt>40</lt></onlyif>
                <add>90</add>
            </wrapwidth>
            <y><copy src="me()" trait="height"/><div>-2</div><add>200</add></y>
        </text>
        <rect name="Mark">
            <y><copy src="sibling(Label)" trait="y"/><add src="sibling(Label)" trait="height"/><add>5</add></y>
        </rect>
    </rect>"#;

fn read(ui: &Ui, path: &str, name: &str) -> Option<f64> {
    let top = fnv_game::ui_hud::prompt_name_tile(ui).unwrap();
    let tile = if path.is_empty() { top } else { ui.find_child_path(top, path).unwrap() };
    ui.tile(tile).get(name).map(Value::num)
}

fn say(ui: &mut Ui, words: &str) {
    let tile = fnv_game::ui_hud::prompt_name_tile(ui).unwrap();
    ui.set_trait_str(tile, "string", words);
}

#[test]
fn nested_texts_are_sized_and_placed_in_the_frame_the_words_change() {
    let mut ui = hud(NESTED);
    with_fonts(|kit| {
        for (words, wrap) in [("Tin Lid", 400.0), ("Broken Radio Cabinet", 90.0), ("Tin Lid", 400.0)] {
            say(&mut ui, words);
            kit.write_widths(&mut ui);
            let height = measure(&font(), 3, words, Some(wrap)).1;
            assert_eq!(read(&ui, "Label", "wrapwidth"), Some(wrap), "{words}");
            assert_eq!(read(&ui, "Label", "height"), Some(height), "{words}");
            assert_eq!(read(&ui, "Label", "y"), Some(200.0 - height / 2.0), "{words}");
            assert_eq!(read(&ui, "Mark", "y"), Some(205.0 + height / 2.0), "{words}");
            // Nothing is left to measure: a second pass writes nothing.
            let writes = ui.trait_write_counts();
            kit.write_widths(&mut ui);
            kit.settle_after_scripts(&mut ui);
            assert_eq!(ui.trait_write_counts(), writes, "{words}");
        }
    });
}

#[test]
fn enabling_cjk_rewraps_an_unchanged_copy() {
    let mut ui = hud(r#"<rect name="justify_center_text">
        <text name="Label"><font>3</font><wrapwidth>40</wrapwidth>
            <string><copy src="parent()" trait="string"/></string>
        </text>
    </rect>"#);
    with_fonts(|kit| {
        let text = "甲乙丙丁";
        for c in text.chars() {
            kit.fonts.faces.get_mut(&3).unwrap().font.extra.insert(c, fnv_font::Glyph { width: 20.0, ..default() });
        }
        say(&mut ui, text);
        kit.write_widths(&mut ui);
        assert_eq!(read(&ui, "Label", "height"), Some(30.0));
        crate::cjk_font::with_enabled_for_test(|| {
            kit.write_widths(&mut ui);
            assert_eq!(read(&ui, "Label", "width"), Some(40.0));
            assert_eq!(read(&ui, "Label", "height"), Some(62.0));
        });
    });
}

#[test]
fn a_script_that_changes_the_words_is_settled_before_the_draw() {
    let mut ui = hud(NESTED);
    with_fonts(|kit| {
        say(&mut ui, "Can");
        kit.write_widths(&mut ui);
        let short = read(&ui, "Label", "height").unwrap();
        say(&mut ui, "Can\nand a lid");
        kit.settle_after_scripts(&mut ui);
        let long = read(&ui, "Label", "height").unwrap();
        assert!(long > short);
        assert_eq!(read(&ui, "Label", "y"), Some(200.0 - long / 2.0));
    });
}

#[test]
fn an_authored_height_and_a_clipped_copy_are_left_alone() {
    let mut ui = hud(r#"<rect name="justify_center_text">
        <text name="Own"><font>3</font><string>A</string><height>15</height></text>
        <rect name="Clip"><clips>1</clips><text name="Cut"><font>3</font><string>A</string></text></rect>
    </rect>"#);
    with_fonts(|kit| kit.write_widths(&mut ui));
    assert_eq!(read(&ui, "Own", "height"), Some(15.0));
    assert_eq!((read(&ui, "Clip/Cut", "width"), read(&ui, "Clip/Cut", "height")), (Some(10.0), None));
}

#[test]
fn a_stock_text_copy_gets_no_measured_height() {
    let mut ui = hud(r#"<text name="justify_center_text"><font>3</font></text>"#);
    say(&mut ui, "Crate");
    with_fonts(|kit| {
        kit.write_widths(&mut ui);
        let writes = ui.trait_write_counts();
        kit.settle_after_scripts(&mut ui);
        assert_eq!(ui.trait_write_counts(), writes);
    });
    assert_eq!(read(&ui, "", "height"), None, "the prompt writes it (`Frame::prompt`)");
}
