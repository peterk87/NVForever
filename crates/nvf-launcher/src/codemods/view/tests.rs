use super::*;

#[test]
fn deep_link_opens_a_confirmation_in_the_browser_before_persisting_or_fetching() {
    let uri = std::ffi::OsString::from("nvforever://add-source?github=Community/CodeMods");
    let handoff = cli_source(["--add-source".into(), uri]).unwrap();
    let mut browser = Browser::from_cli(handoff);
    let ctx = egui::Context::default();
    let home = EngineHome::new(
        std::env::temp_dir().join(format!("nvf-codemod-ui-{}", uuid::Uuid::new_v4())),
    );
    let mut painted = Vec::new();
    for n in 0..3 {
        let input = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(900.0, 560.0),
            )),
            time: Some(f64::from(n) * 0.1),
            focused: true,
            ..Default::default()
        };
        let out = ctx.run_ui(input, |ui| browser.page(ui, Some(&home), ""));
        for shape in &out.shapes {
            collect_words(&shape.shape, &mut painted);
        }
        out.drop_without_applying_deltas();
    }
    assert!(painted
        .iter()
        .any(|text| text == "Third-Party Source (Community/CodeMods)"));
    assert!(painted.iter().any(|text| text == "Add this source"));
    assert!(painted.iter().any(|text| text == "Cancel"));
    assert!(browser.refresh.is_none());
    assert!(!home.root.exists());
}

fn collect_words(shape: &egui::Shape, words: &mut Vec<String>) {
    match shape {
        egui::Shape::Text(text) => words.push(text.galley.text().to_owned()),
        egui::Shape::Vec(shapes) => shapes.iter().for_each(|shape| collect_words(shape, words)),
        _ => {}
    }
}

/// The page's words after a few frames with `events` in the last one.
fn frames(browser: &mut Browser, home: &EngineHome, ini: &str, events: Vec<egui::Event>) -> Vec<String> {
    let ctx = egui::Context::default();
    let mut painted = Vec::new();
    for n in 0..4 {
        let input = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(900.0, 560.0))),
            time: Some(f64::from(n) * 0.1),
            focused: true,
            events: if n == 3 { events.clone() } else { Vec::new() },
            ..Default::default()
        };
        let out = ctx.run_ui(input, |ui| browser.page(ui, Some(home), ini));
        painted.clear();
        for shape in &out.shapes {
            collect_words(&shape.shape, &mut painted);
        }
        out.drop_without_applying_deltas();
    }
    painted
}

/// A browser on its own temporary home, with the catalog request never made.
fn developer_browser() -> (developer::TempHome, EngineHome, Browser) {
    let (temp, home) = developer::temp_home();
    let browser = Browser {
        ready: true,
        ..Browser::default()
    };
    (temp, home, browser)
}

fn says(words: &[String], text: &str) -> bool {
    words.iter().any(|word| word.replace('\n', " ").contains(text))
}

#[test]
fn ticking_developer_mode_asks_once_and_the_button_opens_it_again() {
    let (_temp, home, mut browser) = developer_browser();
    let words = frames(&mut browser, &home, "", Vec::new());
    assert!(says(&words, "Developer mode") && says(&words, "Developer options…"));
    assert!(!says(&words, "Refresh key"), "no pop-up unasked");

    browser.set_developer_mode(&home, true);
    let words = frames(&mut browser, &home, "", Vec::new());
    for text in [
        "Refresh key",
        "No key set",
        "Clear",
        "Reload when files change",
        "ask for permissions again",
        "apply in a running game",
    ] {
        assert!(says(&words, text), "{text} in {words:?}");
    }
    // Cancel leaves developer mode off, and nothing stored.
    browser.close_developer_options(&home, false);
    assert_eq!(developer::read(&home).unwrap(), developer::Options::default());

    browser.set_developer_mode(&home, true);
    browser.close_developer_options(&home, true);
    let stored = developer::read(&home).unwrap();
    assert!(stored.mode && stored.seen && stored.file_reload);

    // Off and on again: no second pop-up.
    browser.set_developer_mode(&home, false);
    browser.set_developer_mode(&home, true);
    assert!(browser.developer_popup.is_none() && developer::read(&home).unwrap().mode);

    // The button opens it any time; it does not change developer mode.
    browser.set_developer_mode(&home, false);
    browser.open_developer_options(false);
    assert!(says(&frames(&mut browser, &home, "", Vec::new()), "Refresh key"));
    browser.close_developer_options(&home, true);
    assert!(!developer::read(&home).unwrap().mode);
}

#[test]
fn the_popup_takes_a_pressed_key_and_warns_when_a_control_has_it() {
    let (_temp, home, mut browser) = developer_browser();
    browser.open_developer_options(false);
    browser.developer_popup.as_mut().unwrap().listening = true;
    let press = |key| egui::Event::Key {
        key,
        physical_key: None,
        pressed: true,
        repeat: false,
        modifiers: egui::Modifiers::NONE,
    };
    let words = frames(&mut browser, &home, "", vec![press(egui::Key::F5)]);
    let popup = browser.developer_popup.as_ref().unwrap();
    assert!(!popup.listening);
    assert_eq!(popup.draft.key, "F5");
    assert!(says(&words, "QuickSave") || says(&frames(&mut browser, &home, "", Vec::new()), "QuickSave"));

    browser.developer_popup.as_mut().unwrap().listening = true;
    frames(&mut browser, &home, "", vec![press(egui::Key::Escape)]);
    let popup = browser.developer_popup.as_ref().expect("Escape only stops the waiting");
    assert!(!popup.listening);
    assert_eq!(popup.draft.key, "F5");
}

#[test]
fn the_popup_refuses_f8_and_says_what_it_does() {
    let (_temp, home, mut browser) = developer_browser();
    browser.open_developer_options(false);
    browser.developer_popup.as_mut().unwrap().listening = true;
    let press = egui::Event::Key {
        key: egui::Key::F8,
        physical_key: None,
        pressed: true,
        repeat: false,
        modifiers: egui::Modifiers::NONE,
    };
    let mut words = frames(&mut browser, &home, "", vec![press]);
    words.extend(frames(&mut browser, &home, "", Vec::new()));
    assert_eq!(browser.developer_popup.as_ref().unwrap().draft.key, "");
    assert!(says(&words, "F8 opens the panel"), "{words:?}");
    assert!(says(&words, "restarts all code mods"), "{words:?}");
}
