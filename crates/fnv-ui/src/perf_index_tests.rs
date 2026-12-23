use super::*;
use crate::MemSource;

#[test]
fn incremental_update_and_value_gen_track_real_changes_only() {
    let xml = r#"<menu name="M">
      <rect name="A"><user0>10</user0><user1><copy src="me()" trait="user0"/><add>5</add></user1></rect>
      <rect name="B"><user0><copy src="sibling(A)" trait="user1"/><mul>2</mul></user0><string>hello</string></rect>
    </menu>"#;
    let src = MemSource::default().with("m.xml", xml);
    let mut ui = Ui::new();
    let _menu = ui.load_menu(&src, "m.xml").unwrap();
    ui.update();
    assert_eq!(ui.get_float("M/A/user1"), Some(15.0));
    assert_eq!(ui.get_float("M/B/user0"), Some(30.0));

    assert!(ui.set_float("M/A/user0", 20.0));
    ui.update();
    assert_eq!(ui.get_float("M/A/user1"), Some(25.0));
    assert_eq!(ui.get_float("M/B/user0"), Some(50.0));
    assert!(ui.dirty_exprs.is_empty());

    // No-op writes leave value_gen unchanged.
    let vgen_before = ui.value_gen();
    assert!(ui.set_float("M/A/user0", 20.0));
    assert!(ui.set_string("M/B/string", "hello"));
    assert_eq!(ui.value_gen(), vgen_before);
    assert_eq!(ui.update(), 0);

    // Incremental update propagates A/user0 -> A/user1 -> B/user0 without full scan.
    ui.evaluations = 0;
    assert!(ui.set_float("M/A/user0", 100.0));
    assert!(ui.value_gen() > vgen_before);
    let changed = ui.update();
    assert_eq!(changed, 2);
    assert_eq!(ui.evaluations, 2);
    assert_eq!(ui.get_float("M/A/user1"), Some(105.0));
    assert_eq!(ui.get_float("M/B/user0"), Some(210.0));
}

#[test]
fn trait_path_cache_rejects_unloaded_tiles_and_keeps_missing_visible_semantics() {
    let xml = r#"<menu name="M"><rect name="Box"><x>1</x></rect></menu>"#;
    let src = MemSource::default().with("m.xml", xml);
    let mut ui = Ui::new();
    let menu = ui.load_menu(&src, "m.xml").unwrap();
    ui.update();

    // An implicit default for scripts does not add a slot to the authored tile.
    assert_eq!(ui.get_float("M/Box/visible"), None);
    assert!(!ui.set_float("M/Box/visible", 0.0));

    // Cached path lookup works and invalidates when tile is unloaded.
    assert!(ui.set_float("M/Box/x", 42.0));
    assert_eq!(ui.get_float("M/Box/x"), Some(42.0));
    assert!(!ui.trait_path_cache_last.slots.is_empty());

    let box_id = ui.find_tile("M/Box").unwrap();
    ui.unload_tile(box_id);
    assert_eq!(ui.cached_trait_path("M/Box/x", Count::FromLast), None);
    assert_eq!(ui.get_float("M/Box/x"), None);
    assert_eq!(ui.missing_visibility_target("M/Box/visible", Count::FromLast), None);
    assert!(ui.is_live(menu));
}

#[test]
fn authored_and_cloned_visibility_targets_require_unique_complete_paths() {
    let src = MemSource::default().with("menu.xml", r#"
        <menu name="M">
            <rect name="Row"/><rect name="Row"><image name="Icon"/></rect>
            <rect name="Row:Label"/>
            <rect name="Hidden"><visible>&false;</visible></rect>
            <template name="QuestRow"><rect name="Quest"/></template>
        </menu>
    "#);
    let mut ui = Ui::new();
    ui.load_menu(&src, "menu.xml").unwrap();
    let target = |ui: &Ui, path: &str| ui.missing_visibility_target(path, Count::FromLast);
    for path in ["M/Row/visible", "M/*/visible", "M/Hidden/visible", "M/QuestRow/visible", "strings()/visible"] {
        assert_eq!(target(&ui, path), None, "{path}");
    }
    for path in ["M/Row:0", "M/Row:1", "M/Row:Label", "M/*/Icon"] {
        assert_eq!(target(&ui, &format!("{path}/Visible")), ui.find_tile(path));
        assert!(ui.find_tile(path).is_some(), "{path}");
    }
    assert_eq!(target(&ui, "M/Quest/visible"), None);
    let quest = ui.add_from_template(&src, "M", "QuestRow", None).unwrap();
    assert_eq!(target(&ui, "M/Quest/visible"), Some(quest));
    assert_eq!(ui.get_float("M/Quest/visible"), None);
}

#[test]
fn set_trait_expr_invalidates_incremental_dependents_and_reevaluates() {
    let xml = r#"<menu name="M">
      <rect name="A"><user0>10</user0><user1><copy src="me()" trait="user0"/><add>5</add></user1></rect>
      <rect name="B"><user0><copy src="sibling(A)" trait="user1"/><mul>2</mul></user0></rect>
    </menu>"#;
    let src = MemSource::default().with("m.xml", xml);
    let mut ui = Ui::new();
    let _menu = ui.load_menu(&src, "m.xml").unwrap();
    ui.update();
    ui.update();
    assert!(ui.set_float("M/A/user0", 20.0));
    ui.update();
    assert!(ui.dirty_exprs.is_empty());

    let a_id = ui.find_tile("M/A").unwrap();
    ui.set_trait_expr(
        a_id,
        "user1",
        vec![
            crate::expr::Op {
                kind: crate::expr::OpKind::Copy,
                arg: crate::expr::Arg::Const(crate::Value::Num(70.0)),
            },
            crate::expr::Op {
                kind: crate::expr::OpKind::Add,
                arg: crate::expr::Arg::Const(crate::Value::Num(32.0)),
            },
        ],
    );
    assert!(!ui.dirty_exprs.is_empty());
    ui.update();
    assert_eq!(ui.get_float("M/A/user1"), Some(102.0));
    assert_eq!(ui.get_float("M/B/user0"), Some(204.0));
}

#[test]
fn prehashed_walk_checks_the_full_trait_name_after_a_hash_match() {
    let mut ui = Ui::new();
    let root = ui.new_tile("menu", "M", None, Origin::Code);
    ui.roots.push(root);
    ui.set_trait(root, "_first", Value::Num(1.0));
    ui.set_trait(root, "_wanted", Value::Num(2.0));
    let first = ui.tile(root).trait_index("_first").unwrap();
    ui.tiles[root.index as usize].trait_hashes[first] = trait_key("_wanted");
    assert_eq!(ui.get_float_cached("M/_WANTED"), Some(2.0));
}

#[test]
fn injections_preserve_unrelated_paths_and_update_affected_paths_immediately() {
    let src = MemSource::default()
        .with("hud.xml", r#"<menu name="HUD"><rect name="Prefab"><text name="Item"><x>1</x></text></rect><text name="Label"><string>old</string></text></menu>"#)
        .with("other.xml", r#"<menu name="Other"><rect name="Row"/><rect name="Row"><x>7</x></rect></menu>"#);
    let mut ui = Ui::new();
    ui.load_menu(&src, "hud.xml").unwrap();
    ui.load_menu(&src, "other.xml").unwrap();

    let first = "HUD/Prefab/Item/x";
    let last = "HUD/Prefab/Item:0/x";
    let miss = "HUD/Prefab/Item:1/x";
    let unrelated = ["HUD/Label/string", "Other/Row/x", "Other/Row:0/missing", "Missing/Row/x"];
    for count in [Count::FromLast, Count::FromFirst] {
        assert_eq!(ui.get_counted_cached(first, count).map(Value::num), Some(1.0));
        assert_eq!(ui.get_counted_cached(last, count).map(Value::num), Some(1.0));
        assert_eq!(ui.get_counted_cached(miss, count), None);
        for path in unrelated {
            ui.get_counted_cached(path, count);
        }
    }

    assert!(ui.inject_text(&src, "HUD/Prefab", r#"<text name="Item"><x>2</x></text>"#));
    for count in [Count::FromLast, Count::FromFirst] {
        let walks = ui.trait_path_walks.load(Ordering::Relaxed);
        for path in unrelated {
            ui.get_counted_cached(path, count);
        }
        assert_eq!(ui.get_counted_cached(first, count).map(Value::num), Some(1.0));
        assert_eq!(ui.trait_path_walks.load(Ordering::Relaxed), walks);
        assert_eq!(ui.get_counted_cached(last, count).map(Value::num), Some(2.0));
        assert_eq!(ui.get_counted_cached(miss, count).map(Value::num), Some(1.0));
    }

    assert!(ui.set_float(last, 3.0));
    assert_eq!(ui.get_float_cached(last), Some(3.0));
    assert!(ui.set_string("HUD/Label/string", "new"));
    assert_eq!(ui.get_counted_cached("HUD/Label/string", Count::FromLast), Some(&Value::Str("new".into())));
}

#[test]
fn trait_buckets_verify_names_even_when_short_keys_collide() {
    let mut ui = Ui::new();
    let root = ui.screen();
    ui.set_trait(root, "_AT@", Value::Num(1.0));
    ui.set_trait(root, "_at`", Value::Num(2.0));
    for i in 0..32 {
        ui.set_trait(root, &format!("user{i}"), Value::Num(3.0));
    }
    assert_eq!(trait_key("_AT@"), trait_key("_at`"));
    assert_eq!(ui.get_float_cached("screen()/_at@"), Some(1.0));
    assert_eq!(ui.get_float_cached("screen()/_AT`"), Some(2.0));
    assert!(ui.remove_trait(root, "_AT@"));
    assert_eq!(ui.get_float_cached("screen()/_at@"), None);
    assert_eq!(ui.get_float_cached("screen()/_AT`"), Some(2.0));
}

#[test]
fn trait_walk_accepts_deep_paths_with_mixed_separators_and_whitespace() {
    let mut ui = Ui::new();
    let mut root = ui.screen();
    for _ in 0..24 {
        root = ui.new_tile("rect", "Depth", Some(root), Origin::Code);
    }
    ui.set_trait(root, "_動", Value::Num(9.0));
    let relative = format!("{} _動 /\u{2003}\\", " Depth \\//\u{2003}/".repeat(24));
    let absolute = format!("/ SCREEN() / {relative}");
    assert_eq!(ui.find_trait_in(ui.screen(), &relative), Some((root, 0)));
    assert_eq!(ui.get_float_cached(&absolute), Some(9.0));
}

#[test]
fn prepared_rows_replay_the_original_writes_warnings_and_dynamic_references() {
    fn build(prepared: bool) -> Ui {
        let xml = r#"<menu name="M"><template name="Entry">
            <_prefix>5</_prefix>
            <rect name="Original">
              <user0>9</user0><USER0>3</USER0>
              <user1><copy src="me()" trait="USER0"/><add>7</add></user1>
              <text name="Caption"><string>&-NotSet;</string><alpha>&true;</alpha></text>
              <rect name="Extra"><_x><unknown>1</unknown></_x></rect>
            </rect>
            <image name="Another"/>
        </template><rect name="List"/></menu>"#;
        let src = MemSource::default().with("m.xml", xml);
        let mut ui = Ui::new();
        ui.load_menu(&src, "m.xml").unwrap();
        let p = ui.find_tile("M/List").unwrap();
        let mut cache = CodeRows::default();
        let mut ids = Vec::new();
        for n in 0..40 {
            let name = format!("RÉcord{n}");
            let id = if prepared {
                cache.add(&mut ui, p, "Entry", &name)
            } else {
                ui.add_code_tile_from_template_under(&MemSource::default(), p, "Entry", Some(&name))
            }.unwrap();
            assert_eq!(ui.tile(id).name, name);
            assert_eq!(ui.tile(id).path_lower, format!("m/list/rÉcord{n}"));
            assert_eq!(ui.tile(p).children.len(), (n + 1) * 2);
            ui.set_trait(id, "USER0", Value::Num(n as f64));
            ids.push(id);
        }
        if prepared {
            assert!(cache.0.as_ref().unwrap().parts.is_some());
        }
        ui.update();
        for (n, &id) in ids.iter().enumerate() {
            assert_eq!(ui.tile(id).get("user1").unwrap().num(), n as f64 + 7.0);
        }
        for i in [39, 0, 18, 7, 7] {
            ui.unload_tile(ids[i]);
        }
        ui.update();
        ui
    }
    let (a, b) = (build(false), build(true));
    assert!(!a.warnings.is_empty());
    assert!(!a.game_strings_read.is_empty());
    assert_eq!(a.warnings, b.warnings);
    assert_eq!(a.game_strings_read, b.game_strings_read);
    assert_eq!(a.trait_write_counts(), b.trait_write_counts());
    assert_eq!((a.gen, a.shape(), a.value_gen()), (b.gen, b.shape(), b.value_gen()));
    assert_eq!(a.slot_gens, b.slot_gens);
    assert_eq!(a.tiles.len(), b.tiles.len());
    for (x, y) in a.tiles.iter().zip(&b.tiles) {
        assert_eq!((&x.name, &x.kind, &x.path_lower, x.live), (&y.name, &y.kind, &y.path_lower, y.live));
        let children = |t: &Tile| t.children.iter().map(|id| (id.index, id.gen)).collect::<Vec<_>>();
        assert_eq!(children(x), children(y));
        assert_eq!(x.traits.len(), y.traits.len());
        for (t, u) in x.traits.iter().zip(&y.traits) {
            assert_eq!((&t.name, &t.value, &t.expr, t.changed, t.write_serial), (&u.name, &u.value, &u.expr, u.changed, u.write_serial));
        }
    }
}

#[test]
fn prepared_rows_detect_template_edits_nested_definitions_and_dead_parents() {
    let xml = r#"<menu name="M">
        <template name="Entry"><rect><height>14</height></rect></template>
        <template name="Nested"><rect><template name="Sub"><text/></template></rect></template>
        <rect name="List"/>
    </menu>"#;
    let mut ui = Ui::new();
    let root = ui.load_menu(&MemSource::default().with("m.xml", xml), "m.xml").unwrap();
    let parent = ui.find_tile("M/List").unwrap();
    let mut rows = CodeRows::default();
    let a = rows.add(&mut ui, parent, "Entry", "First").unwrap();
    let body = Arc::make_mut(&mut ui.tiles[root.index as usize].templates[0].body);
    let Node::Element(row) = &mut body[0] else { panic!("expected row") };
    let Node::Element(height) = &mut row.children[0] else { panic!("expected height") };
    height.children = vec![Node::Text("27".into())];
    let b = rows.add(&mut ui, parent, "Entry", "Second").unwrap();
    assert_eq!(ui.tile(a).get("height").unwrap().num(), 14.0);
    assert_eq!(ui.tile(b).get("height").unwrap().num(), 27.0);
    let c = rows.add(&mut ui, parent, "Nested", "Third").unwrap();
    assert!(rows.0.as_ref().unwrap().parts.is_none());
    assert!(rows.add(&mut ui, c, "Sub", "Child").is_some());
    ui.unload_tile(parent);
    assert!(rows.add(&mut ui, parent, "Entry", "Unreachable").is_none());
}

#[test]
fn identical_row_programs_have_independent_state_and_edits() {
    let source = MemSource::default().with("m.xml", r#"<menu name="M">
        <template name="Row"><rect name="Original">
            <user0>0</user0><user1><copy src="me()" trait="user0"/><add>7</add></user1>
        </rect></template><rect name="List"/></menu>"#);
    let mut ui = Ui::new();
    ui.load_menu(&source, "m.xml").unwrap();
    let list = ui.find_tile("M/List").unwrap();
    let mut rows = CodeRows::default();
    let a = rows.add(&mut ui, list, "Row", "Alpha").unwrap();
    let b = rows.add(&mut ui, list, "Row", "Bravo").unwrap();
    let program = |ui: &Ui, id| {
        let tile = ui.tile(id);
        tile.traits[tile.trait_index("user1").unwrap()].expr.clone().unwrap()
    };
    assert!(Arc::ptr_eq(&program(&ui, a), &program(&ui, b)));
    assert!(Arc::ptr_eq(&ui.tile(a).traits[0].name, &ui.tile(b).traits[0].name));
    ui.set_trait(a, "user0", Value::Num(2.0));
    ui.set_trait(b, "user0", Value::Num(30.0));
    ui.update();
    assert_eq!(ui.tile(a).get("user1"), Some(&Value::Num(9.0)));
    assert_eq!(ui.tile(b).get("user1"), Some(&Value::Num(37.0)));
    ui.set_trait_expr(a, "user1", vec![Op { kind: crate::expr::OpKind::Copy, arg: crate::expr::Arg::Const(Value::Num(19.0)) }]);
    ui.update();
    assert!(!Arc::ptr_eq(&program(&ui, a), &program(&ui, b)));
    assert_eq!(ui.tile(a).get("user1"), Some(&Value::Num(19.0)));
    assert_eq!(ui.tile(b).get("user1"), Some(&Value::Num(37.0)));
    ui.unload_tile(a);
    drop(rows);
    ui.set_trait(b, "user0", Value::Num(4.0));
    ui.update();
    assert_eq!(ui.tile(b).get("user1"), Some(&Value::Num(11.0)));
}

#[test]
fn initial_changes_and_discovered_dependencies_keep_slot_order() {
    // B dirties A (already visited) and C (still to come). C also already
    // has its own change. D must observe C's new value in the same pass.
    let xml = r#"<menu name="M">
      <rect name="A"><user0>10</user0><user1><copy src="sibling(B)" trait="user1"/><add src="me()" trait="user0"/></user1></rect>
      <rect name="B"><user0>11</user0><user1><copy src="me()" trait="user0"/><add>2</add></user1></rect>
      <rect name="C"><user0>12</user0><user1><copy src="sibling(B)" trait="user1"/><add src="me()" trait="user0"/></user1></rect>
      <rect name="D"><user1><copy src="sibling(C)" trait="user1"/><mul>3</mul></user1></rect>
    </menu>"#;
    let mut ui = Ui::new();
    ui.load_menu(&MemSource::default().with("m.xml", xml), "m.xml").unwrap();
    ui.update();
    assert_eq!(ui.get_float("M/D/user1"), Some(75.0));
    assert!(ui.set_float("M/C/user0", 20.0));
    assert!(ui.set_float("M/A/user0", 3.0));
    assert!(ui.set_float("M/B/user0", 5.0));
    ui.dirty_exprs.extend_from_within(..);
    assert_eq!(ui.update_values(), 5);
    assert_eq!(ui.passes, 3);
    assert_eq!(ui.get_float("M/A/user1"), Some(10.0));
    assert_eq!(ui.get_float("M/C/user1"), Some(27.0));
    assert_eq!(ui.get_float("M/D/user1"), Some(81.0));
    assert!(ui.dirty_exprs.is_empty());
    assert_eq!(ui.update_values(), 0);
}
