//! A text's line drawn as one node ([`interface::set_run`]) against the same line drawn a node
//! a letter: the same letters at the same places reach the renderer, through the real painting
//! and Bevy's own layout, stacking, clipping and extraction.

use super::*;
use bevy::app::SubApp;
use bevy::camera::{visibility::VisibilityPlugin, ComputedCameraValues, RenderTargetInfo};
use bevy::ecs::schedule::Schedule;
use bevy::math::Affine2;
use bevy::render::{sync_world::RenderEntity, ExtractSchedule, MainWorld};
use bevy::ui_render::{extract_nvf_glyph_runs, extract_uinode_background_colors, extract_uinode_changes, extract_uinode_images, ExtractedUiItem, ExtractedUiNodes};
use fnv_font::Glyph;
use fnv_ui::MemSource;
use std::time::{Duration, Instant};

#[derive(Resource)]
struct Screen {
    ui: Ui,
    menu: TileId,
}

#[derive(Resource)]
struct Canvas(Entity);

/// When the parts of a frame ended: the painting, the main world's UI passes, the extraction.
#[derive(Resource, Default)]
struct Marks([Option<Instant>; 3]);

#[derive(bevy::app::AppLabel, Clone, Debug, PartialEq, Eq, Hash)]
struct Renderer;

fn paint_screen(mut commands: Commands, screen: Res<Screen>, canvas: Res<Canvas>, mut kit: FontKit, mut nodes: Nodes, glyphs: Res<crate::pad::PadGlyphs>, mut drawn: Local<Drawn>) {
    let (set, _) = pieces(&screen.ui, screen.menu, &|_, _, _| (0.0, 0.0), Select::Whole { kept: &[], strip: None }, true);
    let target = Target::image(canvas.0, Vec2::new(1706.0, 960.0), 1.5, 1);
    paint(&mut commands, &mut drawn, set, target, Brightness::File, 0.0, Some(&screen.ui), &mut kit, &mut nodes, &glyphs);
}

/// A font whose letters differ in every measure, none a whole number.
fn letters(image: Handle<Image>, size: f32) -> Face {
    let glyphs = (0..256u16)
        .map(|i| match i {
            0x20 => Glyph { after: size * 0.27, ..default() },
            0x21..0x7F => {
                let v = |n: u16, span: f32| f32::from((i * 37 + n * 101) % 97) / 97.0 * span;
                let (x, y) = (v(1, 0.9), v(2, 0.9));
                Glyph { uv: [x, y, x + 0.01 + v(3, 0.05), y + 0.02 + v(4, 0.05)], width: size * 0.3 + v(5, size * 0.3), height: size * 0.5 + v(6, size * 0.4), before: v(7, 2.0) - 0.7, after: v(8, 2.0), ascent: size * 0.4 + v(9, size * 0.4) }
            }
            _ => Glyph::default(),
        })
        .collect();
    Face { font: Font { size, texture: String::new(), glyphs, extra: default() }, image: Some((image, Vec2::new(1024.0, 512.0))), vector: None }
}

fn camera(size: UVec2) -> Camera {
    Camera { computed: ComputedCameraValues { target_info: Some(RenderTargetInfo { physical_size: size, scale_factor: 1.5 }), ..default() }, ..default() }
}

fn app(xml: &str, size: UVec2, letter_nodes: bool) -> App {
    let src = MemSource::default().with("t.xml", xml);
    let mut ui = Ui::new();
    let menu = ui.load_menu(&src, "t.xml").unwrap();
    ui.update();
    let mut app = App::new();
    app.add_plugins((MinimalPlugins, bevy::input::InputPlugin, bevy::asset::AssetPlugin::default(), bevy::transform::TransformPlugin, VisibilityPlugin));
    app.init_asset::<Image>().init_asset::<TextureAtlasLayout>().init_asset::<Mesh>().init_asset::<bevy::mesh::skinning::SkinnedMeshInverseBindposes>();
    // The UI plugin's own systems read the pointer's state.
    app.add_plugins((bevy::window::WindowPlugin { primary_window: None, exit_condition: bevy::window::ExitCondition::DontExit, ..default() }, bevy::picking::DefaultPickingPlugins, bevy::text::TextPlugin));
    app.add_plugins(bevy::ui::UiPlugin);
    let mut images = app.world_mut().resource_mut::<Assets<Image>>();
    let faces = [(1, 20.0), (2, 31.0)].map(|(n, size)| (n, letters(images.add(Image::default()), size)));
    app.insert_resource(TileFonts { faces: faces.into(), letter_nodes, ..default() })
        .init_resource::<crate::pad::PadGlyphs>()
        .init_resource::<super::super::runtime_images::RuntimeImages>()
        .init_resource::<bevy::ui_render::GlobalUiDebugOptions>()
        .init_resource::<Marks>()
        .insert_resource(ScriptState::over_no_plugins())
        .insert_resource(Screen { ui, menu })
        .add_systems(Update, paint_screen)
        .add_systems(SpawnScene, |mut m: ResMut<Marks>| m.0[0] = Some(Instant::now()))
        .add_systems(Last, |mut m: ResMut<Marks>| m.0[1] = Some(Instant::now()));

    let mut renderer = SubApp::new();
    renderer.init_resource::<ExtractedUiNodes>();
    renderer.add_schedule(Schedule::new(ExtractSchedule));
    renderer.add_systems(ExtractSchedule, (extract_uinode_changes, extract_uinode_background_colors, extract_uinode_images, extract_nvf_glyph_runs).chain());
    let view = renderer.world_mut().spawn_empty().id();
    renderer.set_extract(|main, render| {
        render.insert_resource(MainWorld::default());
        std::mem::swap(main, &mut **render.resource_mut::<MainWorld>());
        render.run_schedule(ExtractSchedule);
        std::mem::swap(main, &mut **render.resource_mut::<MainWorld>());
        main.resource_mut::<Marks>().0[2] = Some(Instant::now());
    });
    app.insert_sub_app(Renderer, renderer);
    let canvas = app.world_mut().spawn((Camera2d, camera(size), RenderEntity::from(view))).id();
    app.insert_resource(Canvas(canvas));
    app
}

/// Everything the renderer draws, back to front, one line each: numbers print so that they
/// read back the same, so equal lines are equal bits.
fn drawn(app: &App) -> Vec<String> {
    let nodes = app.sub_app(Renderer).world().resource::<ExtractedUiNodes>();
    let mut items: Vec<_> = nodes.uinodes.values().flat_map(|(_, items)| items.values()).collect();
    items.sort_by(|a, b| a.z_order.total_cmp(&b.z_order));
    let line = |node: &bevy::ui_render::ExtractedUiNode, transform: Affine2, rect: Rect, scaling: Option<Vec2>, color: LinearRgba| format!("{:?} {color:?} {transform:?} {rect:?} {scaling:?} {:?}", node.image, node.clip);
    items
        .into_iter()
        .flat_map(|node| match &node.item {
            ExtractedUiItem::Node { color, rect, atlas_scaling, flip_x, flip_y, border_radius, border, node_type } => {
                assert_eq!((*flip_x, *flip_y, *node_type), (false, false, bevy::ui_render::NodeType::Rect));
                assert_eq!((*border_radius, *border), (bevy::ui::ResolvedBorderRadius::ZERO, bevy::sprite::BorderRect::ZERO));
                vec![line(node, node.transform, *rect, *atlas_scaling, *color)]
            }
            ExtractedUiItem::NvfLetters { color, letters } => letters.iter().map(|l| line(node, node.transform * Affine2::from_translation(l.center), l.rect, Some(l.atlas_scaling), *color)).collect(),
            ExtractedUiItem::Glyphs { .. } => panic!("no text of Bevy's here"),
        })
        .collect()
}

fn set(app: &mut App, path: &str, name: &str, v: Value) {
    let mut screen = app.world_mut().resource_mut::<Screen>();
    let t = screen.ui.find_tile(path).unwrap_or_else(|| panic!("{path}"));
    screen.ui.set_trait(t, name, v);
    screen.ui.update();
}

const PAGE: &str = r#"<menu name="M">
    <image name="Bar"><filename>nvf:none</filename><x>3</x><y>4</y><width>90</width><height>31.5</height></image>
    <text name="Title"><string>Goodsprings, Source of Water</string><font>2</font><x>10.3</x><y>7.7</y><alpha>200</alpha></text>
    <text name="Note"><string>Two lines of
words to wrap at this width, or three</string><font>1</font><x>400.1</x><y>99.9</y><width>210</width><wrapwidth>210</wrapwidth><justify>&center;</justify></text>
    <text name="Small"><string>Zoomed, right</string><font>1</font><x>800</x><y>300.4</y><width>200</width><justify>&right;</justify><zoom>70</zoom></text>
    <rect name="List"><x>30.6</x><y>200.2</y><width>181.3</width><height>97.7</height><clips>&true;</clips>
        <text name="A"><string>9mm Pistol + (3) </string><font>1</font><x>2.2</x><y>-9.1</y></text>
        <text name="B"><string>Long name cut at the window's right edge</string><font>1</font><x>2.2</x><y>31.9</y></text>
        <text name="C"><string>Cut below</string><font>2</font><x>2.2</x><y>80.4</y></text>
        <text name="D"><string>Outside</string><font>2</font><x>2.2</x><y>280.4</y></text>
    </rect>
</menu>"#;

/// The same letters, bit for bit and in the same order, at four view sizes: as first drawn,
/// moved, recoloured, with other words, hidden and shown again, and after a new view size.
#[test]
fn a_line_in_one_node_draws_the_letters_its_own_nodes_did() {
    for size in [UVec2::new(1280, 720), UVec2::new(2560, 1440), UVec2::new(1366, 768), UVec2::new(3440, 1439)] {
        let mut old = app(PAGE, size, true);
        let mut new = app(PAGE, size, false);
        let mut before = Vec::new();
        let mut check = |what: &str, change: &dyn Fn(&mut App)| {
            for app in [&mut old, &mut new] {
                change(app);
                // The camera reaches new nodes a frame late.
                app.update();
                app.update();
            }
            let (a, b) = (drawn(&old), drawn(&new));
            assert!(a.len() > 60, "{what} at {size}: {} letters", a.len());
            for (i, (a, b)) in a.iter().zip(&b).enumerate() {
                assert_eq!(a, b, "{what} at {size}: letter {i}");
            }
            assert_eq!(a.len(), b.len(), "{what} at {size}");
            assert_ne!(a, before, "{what} at {size}: changed nothing");
            before = a;
            let runs = |app: &mut App| app.world_mut().query::<&NvfGlyphRun>().iter(app.world()).count();
            assert_eq!(runs(&mut old), 0, "{what}: a node a letter");
            assert!(runs(&mut new) > 5, "{what}: a node a line");
        };
        let num = |path: &'static str, name: &'static str, v: f64| move |app: &mut App| set(app, path, name, Value::Num(v));
        check("first drawn", &|_| {});
        check("moved in its window", &num("M/List/B", "y", 77.13));
        check("the window moved", &num("M/List", "x", 34.17));
        check("faded", &num("M/Title", "alpha", 90.0));
        check("other words", &|app| set(app, "M/Title", "string", Value::Str("Prospector Saloon".into())));
        check("other words, moved and recoloured", &|app| {
            set(app, "M/List/A", "string", Value::Str("10mm Submachine Gun".into()));
            set(app, "M/List/A", "y", Value::Num(3.3));
            set(app, "M/List/A", "alpha", Value::Num(140.0));
        });
        check("other words, centred and zoomed", &|app| {
            set(app, "M/Note", "string", Value::Str("Another text of three lines or so, wrapped at its width too".into()));
            set(app, "M/Small", "string", Value::Str("Right".into()));
        });
        check("fewer lines", &|app| set(app, "M/Note", "string", Value::Str("One".into())));
        check("more lines", &|app| set(app, "M/Note", "string", Value::Str("Now many more words than fit in the one line it had".into())));
        check("hidden", &num("M/Small", "visible", 0.0));
        check("shown", &num("M/Small", "visible", 1.0));
        check("a new view size", &|app| {
            let canvas = app.world().resource::<Canvas>().0;
            app.world_mut().entity_mut(canvas).insert(camera(size + UVec2::new(111, 77)));
        });
    }
}

/// Other words, even on another number of lines, are written into the nodes a text has: only
/// a line more is spawned and only a line less goes.
#[test]
fn other_words_keep_the_texts_nodes() {
    let mut app = app(PAGE, UVec2::new(1280, 720), false);
    app.update();
    let nodes = |app: &mut App| app.world_mut().query_filtered::<Entity, With<Node>>().iter(app.world()).collect::<HashSet<_>>();
    let first = nodes(&mut app);
    for (path, words) in [("M/Title", "Prospector Saloon"), ("M/List/A", "Varmint Rifle"), ("M/Small", "Other")] {
        set(&mut app, path, "string", Value::Str(words.into()));
        app.update();
        assert_eq!(nodes(&mut app), first, "{path}");
    }
    let lines = |app: &mut App, words: &str| {
        set(app, "M/Note", "string", Value::Str(words.into()));
        app.update();
        nodes(app)
    };
    let one = lines(&mut app, "One");
    assert!(one.len() < first.len() && one.is_subset(&first), "lines gone");
    let more = lines(&mut app, "One\nTwo\nThree");
    assert!(more.len() == one.len() + 2 && more.is_superset(&one), "two lines more");
    // Another font is more than other words.
    set(&mut app, "M/Title", "font", Value::Num(1.0));
    app.update();
    assert!(!nodes(&mut app).is_superset(&more), "spawned again");
}

/// Two lists of 14 rows shown and an item card, as the container menu.
fn lists() -> String {
    let mut xml = String::from(r#"<menu name="M">"#);
    for (list, x) in [("L", 100), ("R", 900)] {
        xml += &format!(r#"<rect name="{list}"><x>{x}</x><y>150</y><width>600</width><height>500</height><clips>&true;</clips>"#);
        for i in 0..14 {
            xml += &format!(r#"<text name="T{i}"><string>{}</string><font>1</font><x>20</x><y>{}</y></text>"#, words(list, i, 0), i * 35);
        }
        xml += "</rect>";
    }
    for i in 0..12 {
        xml += &format!(r#"<text name="C{i}"><string>{}</string><font>2</font><x>{}</x><y>{}</y></text>"#, words("C", i, 0), 300 + i % 4 * 200, 700 + i / 4 * 40);
    }
    xml + "</menu>"
}

fn words(list: &str, i: usize, turn: usize) -> String {
    let all = ["Hunting Revolver", "Stimpak", "Doctor's Bag and Supplies", "Purified Water", ".357 Magnum Round (24)", "Leather Armor, Reinforced", "Scrap Metal"];
    format!("{} {list}{}", all[(i + turn) % all.len()], i + turn)
}

/// What a frame costs, a node a letter and a node a line: `cargo test ... measure_text_runs
/// -- --ignored --nocapture`.
#[test]
#[ignore = "a measurement"]
fn measure_text_runs() {
    for letter_nodes in [true, false, true, false] {
        let mut app = app(&lists(), UVec2::new(2560, 1440), letter_nodes);
        for _ in 0..5 {
            app.update();
        }
        let nodes = app.world_mut().query_filtered::<(), With<Node>>().iter(app.world()).count();
        println!("{}: {nodes} nodes, {} letters", if letter_nodes { "a node a letter" } else { "a node a line" }, drawn(&app).len());
        for what in ["other words", "scrolled"] {
            let mut parts: [Vec<Duration>; 4] = default();
            for turn in 1..=200usize {
                for list in ["L", "R"] {
                    for i in 0..14 {
                        let path = format!("M/{list}/T{i}");
                        match what {
                            "other words" => set(&mut app, &path, "string", Value::Str(words(list, i, turn))),
                            _ => set(&mut app, &path, "y", Value::Num((i * 35 + turn % 2 * 10) as f64)),
                        }
                    }
                }
                let start = Instant::now();
                app.update();
                let ends = app.world().resource::<Marks>().0.map(Option::unwrap);
                for (part, (a, b)) in parts.iter_mut().zip([(start, ends[0]), (ends[0], ends[1]), (ends[1], ends[2]), (start, ends[2])]) {
                    part.push(b - a);
                }
            }
            let median = parts.map(|mut p| {
                p.sort();
                p[p.len() / 2].as_secs_f64() * 1e3
            });
            println!("  {what}: painting {:.2} ms, UI passes {:.2} ms, extraction {:.2} ms, all {:.2} ms", median[0], median[1], median[2], median[3]);
        }
    }
}
