//! The looks of rigs with their tracks looked up once and clips that stand still passed over
//! (`NVF_MATERIAL_ANIM`), held to those worked out anew in every frame.

use super::*;
use crate::anim_play::{Clip, OwnCycle};
use fnv_nif::anim::{Channel, Key, KeyKind, Keys, ValueTrack};

/// What one frame does to the rig.
#[derive(Resource, Default, Clone, Copy)]
struct Step {
    dt: f32,
    dark: bool,
    fade: f32,
    /// Another clip poses the shapes too, before the idle does.
    other: bool,
}

#[derive(Resource)]
struct Other(Vec<MaterialTrack>);

fn track(shape: &str, target: MaterialTarget, kind: KeyKind, values: &[f32], cycle: Option<OwnCycle>) -> MaterialTrack {
    let keys = values.iter().enumerate().map(|(i, v)| Key { time: i as f32, value: [*v], forward: [0.0], backward: [0.0], tbc: [0.0; 3] }).collect();
    MaterialTrack { shape: shape.into(), target, values: Arc::new(ValueTrack::Float(Channel::Keys(Keys { kind, keys }))), cycle, priority: 0 }
}

fn drive(step: Res<Step>, other: Res<Other>, mut rigs: Query<(&mut Playing, &mut RigMaterials)>, mut drawing: RigMaterialDrawing) {
    for (mut p, mut rig) in &mut rigs {
        p.time += step.dt;
        (rig.dark, rig.fade) = (step.dark, step.fade);
        if step.other {
            rig.apply(&other.0, p.time, p.time, false, &mut drawing);
        }
    }
}

/// Three shapes of a rig: a scroll, an unlit lamp and a fading sheet with a cycle of its own.
fn app(direct: bool) -> (App, Entity) {
    let mut app = App::new();
    let own = OwnCycle { start: 0.0, stop: 3.0, frequency: 1.5, phase: 0.25, cycle_type: 0 };
    let idle = vec![
        track("scroll", MaterialTarget::UvOffset(0), KeyKind::Linear, &[0.0, 1.0, 0.3], None),
        track("lamp", MaterialTarget::EmissiveMult, KeyKind::Constant, &[1.0, 0.0, 0.5], None),
        track("sheet", MaterialTarget::Alpha, KeyKind::Linear, &[1.0, 0.0, 0.8, 0.1], Some(own)),
        track("scroll", MaterialTarget::UvOffset(1), KeyKind::Linear, &[0.0, 0.5, 0.0], None),
        track("nothing", MaterialTarget::Alpha, KeyKind::Linear, &[1.0, 0.0], None),
    ];
    let other = vec![track("scroll", MaterialTarget::UvRotate, KeyKind::Linear, &[0.0, 2.0], None), track("lamp", MaterialTarget::Alpha, KeyKind::Linear, &[0.2, 0.9], None)];
    app.init_resource::<Assets<NifMaterial>>()
        .insert_resource(UnseenMaterials { on: true, direct, behind: HashSet::default(), counts: Counts::default() })
        .insert_resource(Step { fade: 1.0, ..default() })
        .insert_resource(Other(other))
        .add_systems(Update, (bind_rig_materials, drive, animate_rig_materials).chain());
    let clip = Clip::from_controllers(idle, Vec::new(), Vec::new());
    let mut playing = Playing::new("rig", &clip, |_| None);
    (playing.start, playing.stop, playing.cycle_type, playing.time) = (0.0, 2.0, 2, 0.0);
    let slots = ["scroll", "lamp", "sheet"].map(|shape| {
        let mut material = NifMaterial::default();
        material.base.unlit = shape == "lamp";
        material.base.alpha_mode = if shape == "scroll" { AlphaMode::Opaque } else { AlphaMode::Blend };
        let shared = app.world_mut().resource_mut::<Assets<NifMaterial>>().add(material);
        let mesh = app.world_mut().spawn(MeshMaterial3d(shared.clone())).id();
        MaterialSlot::new(shape.into(), mesh, shared, [1.0, 0.8, 0.3], 1.0, 1.0)
    });
    let rig = app.world_mut().spawn((playing, RigMaterials { slots: slots.into(), idle: Arc::new(clip.materials.clone()), dark: false, fade: 1.0 })).id();
    (app, rig)
}

/// What the shapes' materials hold, to the bit.
fn looks(app: &App, rig: Entity) -> Vec<String> {
    let materials = app.world().resource::<Assets<NifMaterial>>();
    let slots = &app.world().get::<RigMaterials>(rig).unwrap().slots;
    slots.iter().map(|slot| materials.get(&slot.handle).unwrap()).map(|m| format!("{:?} {:?} {:?} {}", m.base.emissive, m.base.base_color, m.base.uv_transform, m.extension.refraction)).collect()
}

#[test]
fn the_looks_are_those_worked_out_in_every_frame() {
    let ((mut old, a), (mut new, b)) = (app(false), app(true));
    let mut n = 9u64;
    let mut roll = |of: u64| {
        n = n.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
        (n >> 33) % of
    };
    let (mut dark, mut fade, mut changes) = (false, 1.0, 0);
    let mut last = Vec::new();
    for frame in 0..600 {
        if roll(20) == 0 {
            dark = !dark;
        }
        if roll(15) == 0 {
            fade = [1.0, 0.5, 0.0, 1.0][roll(4) as usize];
        }
        // Every so often the idle starts over, or is another one.
        let again = roll(40) == 0;
        let swap = roll(60) == 0;
        let step = Step { dt: [0.0, 0.016, 0.1][roll(3) as usize], dark, fade, other: roll(12) == 0 };
        for (app, rig) in [(&mut old, a), (&mut new, b)] {
            if again {
                app.world_mut().get_mut::<Playing>(rig).unwrap().time = 0.0;
            }
            if swap {
                let mut rig = app.world_mut().get_mut::<RigMaterials>(rig).unwrap();
                let tracks: Vec<_> = rig.idle.iter().rev().cloned().collect();
                rig.idle = Arc::new(tracks);
            }
            *app.world_mut().resource_mut::<Step>() = step;
            app.update();
        }
        let now = looks(&old, a);
        assert_eq!(now, looks(&new, b), "frame {frame}");
        changes += usize::from(now != last);
        last = now;
    }
    assert!(changes > 100, "{changes} frames with another look");
    assert_eq!(old.world().resource::<UnseenMaterials>().stood_still(), 0);
    assert!(new.world().resource::<UnseenMaterials>().stood_still() > 300);
}

#[test]
fn a_clip_at_its_end_poses_nothing_until_something_changes() {
    let (mut app, rig) = app(true);
    let still = |app: &App| app.world().resource::<UnseenMaterials>().stood_still();
    app.world_mut().resource_mut::<Step>().dt = 5.0;
    app.update();
    app.update();
    let before = still(&app);
    app.update();
    // The sheet's track goes round by itself, whatever the clip does.
    assert_eq!(still(&app), before + 2);
    app.world_mut().resource_mut::<Step>().dt = 0.0;
    app.update();
    assert_eq!(still(&app), before + 5);
    // Switched off: the lamp goes dark in that frame, then all rest again.
    let lit = looks(&app, rig);
    app.world_mut().resource_mut::<Step>().dark = true;
    app.update();
    assert_eq!(still(&app), before + 5);
    assert_ne!(looks(&app, rig)[1], lit[1]);
    app.update();
    assert_eq!(still(&app), before + 8);
}
