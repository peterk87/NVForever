use super::*;

#[test]
fn acknowledge_materials_skips_when_settled_and_rechecks_on_rev_or_hold_change() {
    use bevy::render::erased_render_asset::ErasedRenderAssets;
    use bevy::render::material_bind_groups::MaterialBindGroupAllocators;

    let mut app = App::new();
    let shared = BlendReadiness::default();
    app.insert_resource(shared.clone())
        .insert_resource(ReadinessInput::default())
        .init_resource::<ErasedRenderAssets<bevy::pbr::PreparedMaterial>>()
        .init_resource::<MaterialBindGroupAllocators>()
        .add_systems(Update, acknowledge_materials);

    // Empty set settles on the first frame (ready.len() == 0 == all_count).
    app.update();
    assert!(shared.snapshot().is_empty());

    // Inject a sentinel into `shared.ready` to verify settled_state skips rewriting on steady frames.
    let sentinel = AssetId::<NifBlendMaterial>::default();
    shared.mark_ready(sentinel);
    app.update();
    assert!(
        shared.usable(sentinel),
        "settled steady frame must skip rebuilding shared.ready",
    );

    // Changing `ids_rev` invalidates `settled_state` and re-runs acknowledgement.
    app.world_mut().resource_mut::<ReadinessInput>().ids_rev += 1;
    app.update();
    assert!(
        !shared.usable(sentinel),
        "ids_rev bump must re-run acknowledgement",
    );

    // Changing `hold` also invalidates `settled_state`.
    shared.mark_ready(sentinel);
    shared.hold(1);
    app.update();
    assert!(
        !shared.usable(sentinel),
        "hold step change must re-run acknowledgement",
    );
}

#[test]
fn follow_coverage_in_place_edit_and_asset_modified_invalidate_settled_readiness() {
    use bevy::render::erased_render_asset::ErasedRenderAssets;
    use bevy::render::material_bind_groups::MaterialBindGroupAllocators;

    let mut blends = Assets::<NifBlendMaterial>::default();
    let cache = SurfaceCache::default();
    let surface = Arc::new(crate::terrain_surface::PublishedSurface::default());
    let mut mat = enabled_material(&NifMaterial::default(), parse("24:status").unwrap(), &surface);
    // Make the clone's current coverage differ from `cache.coverage_for(&surface)` (0)
    // so `restrict_clone` edits it in place through `blends.get_mut`.
    mat.extension.mesh_terrain_origin.z = 1.0;
    let handle = blends.add(mat);
    let id = handle.id();

    let mut variants = Variants::default();
    variants.publications.insert(id, surface.clone());
    variants.surfaces.insert(publication_key(&surface), (surface, None));
    let rev0 = variants.id_rev;

    let changed = follow_coverage(&cache, &mut variants, &mut blends, 8);
    assert_eq!(changed, 1, "restrict_clone should mutate the clone in place");
    assert_eq!(variants.id_rev, rev0.wrapping_add(1), "in-place restrict_clone edit must bump id_rev");

    // A steady follow_coverage pass with no further clone changes must not bump id_rev.
    let changed_again = follow_coverage(&cache, &mut variants, &mut blends, 8);
    assert_eq!(changed_again, 0);
    assert_eq!(variants.id_rev, rev0.wrapping_add(1));

    // Verify both `variants.id_rev` bump and `AssetEvent::Modified` bump `ReadinessInput::ids_rev`
    // and invalidate `acknowledge_materials`'s `settled_state`.
    let mut input = ReadinessInput::default();
    let mut last_rev = None;
    sync_readiness_input(&mut input, &variants, false, &mut last_rev);
    let ids_rev_after_initial = input.ids_rev;
    assert!(input.ids.contains(&id));

    // Steady frame (same id_rev, no AssetEvent::Modified): no ids_rev bump.
    sync_readiness_input(&mut input, &variants, false, &mut last_rev);
    assert_eq!(input.ids_rev, ids_rev_after_initial);

    // An external AssetEvent::Modified (e.g., HDR respecialize) bumps ids_rev even when id_rev is unchanged.
    sync_readiness_input(&mut input, &variants, true, &mut last_rev);
    assert_eq!(input.ids_rev, ids_rev_after_initial.wrapping_add(1));

    // Settle acknowledge_materials, inject a sentinel, then confirm a subsequent in-place
    // edit via `follow_coverage` -> `sync_readiness_input` invalidates `settled_state`.
    let mut app = App::new();
    let shared = BlendReadiness::default();
    app.insert_resource(shared.clone())
        .insert_resource(ReadinessInput::default())
        .init_resource::<ErasedRenderAssets<bevy::pbr::PreparedMaterial>>()
        .init_resource::<MaterialBindGroupAllocators>()
        .add_systems(Update, acknowledge_materials);
    app.update();

    let sentinel = AssetId::<NifBlendMaterial>::default();
    shared.mark_ready(sentinel);
    blends.get_mut(&handle).unwrap().extension.mesh_terrain_origin.z = 2.0;
    for (_, applied) in variants.surfaces.values_mut() {
        *applied = None;
    }
    assert_eq!(follow_coverage(&cache, &mut variants, &mut blends, 8), 1);
    {
        let mut r_input = app.world_mut().resource_mut::<ReadinessInput>();
        sync_readiness_input(&mut r_input, &variants, false, &mut last_rev);
        r_input.ids.clear(); // keep empty so acknowledge_materials re-runs and clears sentinel
    }
    app.update();
    assert!(
        !shared.usable(sentinel),
        "in-place follow_coverage edit must invalidate settled_state and re-run acknowledgement",
    );
}

#[test]
fn coverage_budget_resumes_across_two_revisions_of_one_atlas() {
    let cache = SurfaceCache::default();
    let mut variants = Variants::default();
    let mut blends = Assets::<NifBlendMaterial>::default();
    let mut handles = Vec::new();
    for mask in [1u32, 2] {
        let mut surface = crate::terrain_surface::PublishedSurface::default();
        surface.revision = u64::from(mask);
        surface.coverage = mask;
        let surface = Arc::new(surface);
        variants.surfaces.insert(publication_key(&surface), (surface.clone(), None));
        for _ in 0..3 {
            let mut mat = enabled_material(&NifMaterial::default(), parse("24:status").unwrap(), &surface);
            mat.extension.mesh_terrain_origin.z = 0.0;
            let handle = blends.add(mat);
            variants.publications.insert(handle.id(), surface.clone());
            handles.push((handle, mask));
        }
    }
    for expected in 1..=6 {
        assert_eq!(follow_coverage(&cache, &mut variants, &mut blends, 1), 1);
        let mut done = 0;
        for (handle, mask) in &handles {
            let actual = blends.get(handle).unwrap().extension.mesh_terrain_origin.z;
            assert!(actual == 0.0 || actual == *mask as f32);
            done += usize::from(actual != 0.0);
        }
        assert_eq!(done, expected);
    }
    assert_eq!(follow_coverage(&cache, &mut variants, &mut blends, 1), 0);
    assert!(variants.surfaces.values().all(|(p, applied)| *applied == Some(p.coverage)));
}

#[test]
fn a_partial_coverage_walk_cannot_skip_a_return_to_the_old_mask() {
    let cache = SurfaceCache::default();
    let mut variants = Variants::default();
    let mut blends = Assets::<NifBlendMaterial>::default();
    let mut surface = crate::terrain_surface::PublishedSurface::default();
    surface.coverage = 3;
    let surface = Arc::new(surface);
    let key = publication_key(&surface);
    let mut handles = Vec::new();
    for _ in 0..3 {
        let handle = blends.add(enabled_material(&NifMaterial::default(), parse("24:status").unwrap(), &surface));
        variants.publications.insert(handle.id(), surface.clone());
        handles.push(handle);
    }
    variants.surfaces.insert(key, (surface, Some(3)));
    // In a context-free fixture coverage_for reads the stored mask. Model
    // the live mask retreating for one frame, then returning to its old value.
    for mask in [1, 3] {
        Arc::make_mut(&mut variants.surfaces.get_mut(&key).unwrap().0).coverage = mask;
        for p in variants.publications.values_mut() { Arc::make_mut(p).coverage = mask; }
        assert_eq!(follow_coverage(&cache, &mut variants, &mut blends, 1), 1);
    }
    for h in &handles {
        assert_eq!(blends.get(h).unwrap().extension.mesh_terrain_origin.z, 3.0);
    }
}

#[test]
fn source_stamp_keeps_numeric_channels_and_flags_separate() {
    let base = NifMaterial::default();
    let mut seen = HashSet::from([SourceStamp::of(&base).0]);
    let mut check = |edit: fn(&mut NifMaterial)| {
        let mut changed = base.clone();
        edit(&mut changed);
        assert!(seen.insert(SourceStamp::of(&changed).0));
    };
    check(|m| m.base.emissive.green = 2.25);
    check(|m| m.base.emissive.blue = 2.25);
    check(|m| m.base.uv_transform.matrix2.x_axis.y = 2.25);
    check(|m| m.base.uv_transform.matrix2.y_axis.x = 2.25);
    check(|m| m.base.uv_transform.translation.y = 2.25);
    check(|m| m.extension.metal_gain = 2.25);
    check(|m| m.extension.terrain_repeat = 2.25);
    check(|m| m.extension.emissive_rule.w = 2.25);
    check(|m| m.extension.holes_edge.w = 2.25);
    check(|m| m.extension.soft.w = 2.25);
    check(|m| m.extension.blended_cutout = Some(2.25));
    check(|m| m.base.alpha_mode = AlphaMode::Mask(2.25));
    check(|m| m.base.alpha_mode = AlphaMode::Mask(2.5));
    check(|m| m.base.flip_normal_map_y = !m.base.flip_normal_map_y);
    check(|m| m.extension.depth_write = !m.extension.depth_write);
    check(|m| m.extension.anti_tiling = !m.extension.anti_tiling);
    check(|m| m.extension.skin = !m.extension.skin);
    check(|m| m.extension.foliage = !m.extension.foliage);
}


#[test]
fn source_stamp_tracks_texture_slot_order_and_normalizes_float_edits() {
    let mut images = Assets::<Image>::default();
    let choices = [None, Some(images.add(Image::default())), Some(images.add(Image::default())), Some(Handle::default())];
    let mut m = NifMaterial::default();
    let mut seen = HashSet::new();
    // Two different asset indices, the UUID handle and an empty slot. Moving
    // a texture to a different slot must count even when the set stays fixed.
    for code in 0..choices.len().pow(8) {
        let mut k = code;
        let b = &mut m.base;
        for slot in [
            &mut b.base_color_texture, &mut b.emissive_texture, &mut b.metallic_roughness_texture, &mut b.normal_map_texture,
            &mut b.occlusion_texture, &mut b.specular_texture, &mut b.specular_tint_texture, &mut b.depth_map,
        ] {
            *slot = choices[k % choices.len()].clone();
            k /= choices.len();
        }
        assert!(seen.insert(SourceStamp::of(&m).0), "texture assignment {code}");
    }
    let mut depth = |v| {
        m.base.depth_bias = v;
        SourceStamp::of(&m)
    };
    assert_eq!(depth(-0.0), depth(0.0));
    assert_eq!(depth(f32::NAN), depth(f32::from_bits(0xffd0_0000)));
    assert_ne!(depth(1.0), depth(f32::from_bits(1.0f32.to_bits() + 1)));
}

#[test]
fn a_retired_material_loses_both_its_age_and_its_first_hold_step() {
    use bevy::render::erased_render_asset::ErasedRenderAssets;
    use bevy::render::material_bind_groups::MaterialBindGroupAllocators;
    let mut app = App::new();
    let shared = BlendReadiness::default();
    app.insert_resource(shared.clone())
        .init_resource::<ReadinessInput>()
        .init_resource::<ErasedRenderAssets<bevy::pbr::PreparedMaterial>>()
        .init_resource::<MaterialBindGroupAllocators>()
        .add_systems(Update, acknowledge_materials);
    let blends = Assets::<NifBlendMaterial>::default();
    let a = blends.reserve_handle();
    let b = blends.reserve_handle();
    for (step, ids, a_seen, b_seen) in [
        (3, vec![a.id()], Some((1, 3)), None),
        (4, vec![a.id(), b.id()], Some((2, 3)), Some((1, 4))),
        (4, vec![b.id()], None, Some((2, 4))),
        (5, vec![a.id()], Some((1, 5)), None),
    ] {
        shared.hold(step);
        {
            let mut input = app.world_mut().resource_mut::<ReadinessInput>();
            input.ids = ids.into_iter().collect();
            input.ids_rev += 1;
            input.source_rev = step + 10;
        }
        app.update();
        assert_eq!(shared.checked.load(Ordering::Acquire), step + 10);
        let seen = &app.world().resource::<ReadinessInput>().observations;
        assert_eq!(seen.get(&a.id()).copied(), a_seen);
        assert_eq!(seen.get(&b.id()).copied(), b_seen);
    }
}
