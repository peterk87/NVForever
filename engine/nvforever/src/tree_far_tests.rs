use super::*;

/// A tree being put together: its leaf cards and its post.
#[derive(Default)]
struct Tree {
    leaves: Vertices,
    corners: Vec<[f32; 2]>,
    wood: Option<Mesh>,
    scale: f32,
}

impl Tree {
    /// So small a unit that no leaf card is thinned at any size.
    fn small() -> Tree {
        Tree { scale: 0.001, ..default() }
    }

    /// A square leaf card of `size` with its middle at `place`.
    fn leaf(&mut self, place: [f32; 3], size: f32, colour: [f32; 4]) {
        let h = size / 2.0;
        for (corner, uv) in [([-h, -h], [0.0, 1.0]), ([h, -h], [1.0, 1.0]), ([h, h], [1.0, 0.0]), ([-h, h], [0.0, 0.0])] {
            self.leaves.positions.push(place);
            self.leaves.normals.push([0.0, 1.0, 0.0]);
            self.leaves.uvs.push(uv);
            self.leaves.colours.push(colour);
            self.corners.push(corner);
        }
    }

    /// A square blue post around the trunk's axis, `half` to each side, from the ground to `top`.
    fn post(mut self, half: f32, top: f32) -> Tree {
        let (mut positions, mut normals, mut indices) = (Vec::new(), Vec::new(), Vec::new());
        for z in [0.0, top] {
            for [x, y] in [[half, half], [-half, half], [-half, -half], [half, -half]] {
                positions.push([x, y, z]);
                normals.push(Vec3::new(x, y, 0.0).normalize().to_array());
            }
        }
        for i in 0..4u32 {
            let j = (i + 1) % 4;
            indices.extend([i, j, 4 + j, i, 4 + j, 4 + i]);
        }
        // The vertex colour takes the red and green out of the bark's plain colour (`PLAIN_BARK`),
        // and makes up for its dark blue.
        self.wood = Some(
            mesh()
                .with_inserted_attribute(Mesh::ATTRIBUTE_POSITION, positions)
                .with_inserted_attribute(Mesh::ATTRIBUTE_NORMAL, normals)
                .with_inserted_attribute(Mesh::ATTRIBUTE_UV_0, vec![[0.0f32; 2]; 8])
                .with_inserted_attribute(Mesh::ATTRIBUTE_COLOR, vec![[0.0f32, 0.0, 20.0, 1.0]; 8])
                .with_inserted_indices(Indices::U32(indices)),
        );
        self
    }

    fn model(self) -> Model {
        let leaves = mesh()
            .with_inserted_attribute(Mesh::ATTRIBUTE_POSITION, self.leaves.positions)
            .with_inserted_attribute(Mesh::ATTRIBUTE_NORMAL, self.leaves.normals)
            .with_inserted_attribute(Mesh::ATTRIBUTE_UV_0, self.leaves.uvs)
            .with_inserted_attribute(Mesh::ATTRIBUTE_UV_1, self.corners)
            .with_inserted_attribute(Mesh::ATTRIBUTE_COLOR, self.leaves.colours);
        Model::new(self.wood.as_ref(), &leaves, self.scale)
    }
}

fn mesh() -> Mesh {
    Mesh::new(bevy::mesh::PrimitiveTopology::TriangleList, bevy::asset::RenderAssetUsages::default())
}

/// A texture of one colour.
fn plain(c: [f32; 4]) -> Sheet {
    Sheet(vec![(1, 1, vec![c])])
}

const RED: [f32; 4] = [1.0, 0.0, 0.0, 1.0];
const GREEN: [f32; 4] = [0.0, 1.0, 0.0, 1.0];

/// Where the covered texels of `colour` lie in a view: their mean, 0 to 1 from the top left.
fn middle(v: &View, side: usize, colour: impl Fn(&[f32; 4]) -> bool) -> Option<Vec2> {
    let at: Vec<Vec2> = (0..side * side).filter(|o| v.colours[*o][3] > 0.0 && colour(&v.colours[*o])).map(|o| Vec2::new((o % side) as f32 + 0.5, (o / side) as f32 + 0.5) / side as f32).collect();
    (!at.is_empty()).then(|| at.iter().sum::<Vec2>() / at.len() as f32)
}

#[test]
fn each_view_is_the_tree_seen_from_its_heading() {
    let mut t = Tree::small();
    // Along +y and high up; a wide model, so that the frame is known.
    t.leaf([0.0, 8.0, 9.0], 2.0, RED);
    t.leaf([0.0, -9.0, 1.0], 2.0, GREEN);
    let m = t.model();
    let f = m.frame().unwrap();
    assert_eq!((f.half, f.low, f.high), (10.0, 0.0, 10.0));
    let sheet = plain([1.0; 4]);
    let red = |k: usize| middle(&m.view(&f, k, SIDE, None, &sheet), SIDE, |c| c[0] > 0.5).unwrap();
    // The eye at +x has +y on its right.
    let p = red(0);
    assert!((p - Vec2::new(0.9, 0.1)).length() < 0.03, "{p}");
    // From +y it stands before the axis, from -x on the left, from -y behind the axis.
    for (k, x) in [(HEADINGS / 4, 0.5), (HEADINGS / 2, 0.1), (3 * HEADINGS / 4, 0.5)] {
        let p = red(k);
        assert!((p - Vec2::new(x, 0.1)).length() < 0.03, "{k}: {p}");
    }
}

#[test]
fn what_is_nearer_hides_what_is_behind_it() {
    let mut t = Tree::small().post(1.5, 10.0);
    t.leaf([3.0, 0.0, 5.0], 2.0, RED);
    t.leaf([0.0, -9.0, 5.0], 2.0, GREEN);
    let m = t.model();
    let f = m.frame().unwrap();
    let sheet = plain([1.0; 4]);
    let seen = |k: usize| {
        let v = m.view(&f, k, SIDE, None, &sheet);
        [middle(&v, SIDE, |c| c[0] > 0.5).is_some(), middle(&v, SIDE, |c| c[2] > 0.5).is_some(), middle(&v, SIDE, |c| c[1] > 0.5).is_some()]
    };
    assert_eq!(seen(0), [true, true, true], "from +x: the red leaf before the post");
    assert_eq!(seen(HEADINGS / 2), [false, true, true], "from -x: behind it");
    assert_eq!(seen(HEADINGS / 4), [true, true, false], "from +y the green one is behind it");
}

#[test]
fn a_clear_picture_cannot_stand_for_the_tree() {
    let mut l = Tree::small();
    l.leaf([0.0, 0.0, 5.0], 6.0, RED);
    let m = l.model();
    assert!(m.picture(None, &plain([1.0, 1.0, 1.0, 0.4])).is_none());
    assert!(m.picture(None, &plain([1.0; 4])).is_some());
}

#[test]
fn a_texel_the_leaf_material_would_cut_is_not_drawn_and_takes_its_neighbours_colour() {
    let mut t = Tree::small();
    t.leaf([0.0, 0.0, 5.0], 6.0, RED);
    let m = t.model();
    let f = m.frame().unwrap();
    let clear = m.view(&f, 0, SIDE, None, &plain([1.0, 1.0, 1.0, 0.4]));
    assert!(clear.colours.iter().all(|c| c[3] == 0.0));
    let v = m.view(&f, 0, SIDE, None, &plain([1.0, 1.0, 1.0, 0.6]));
    for (o, c) in v.colours.iter().enumerate() {
        let edge = [o % SIDE, o / SIDE].iter().any(|i| *i == 0 || *i == SIDE - 1);
        assert_eq!(c[3], if edge { 0.0 } else { 1.0 }, "the card fills the view but for its rim: {o}");
        assert_eq!(c[..3], RED[..3], "clear texels too");
        assert_eq!(v.normals[o], Vec3::Y);
    }
}

/// A crown of many small cards, thinned and grown with the distance, covers about as much of the
/// view at every size, and the views do not run into each other.
#[test]
fn a_crown_is_as_dense_at_every_size() {
    // 100 of the tree's units are 200 of the game's: a desert shrub.
    let mut t = Tree { scale: 2.0, ..default() }.post(1.0, 40.0);
    let mut seed = 7u64;
    let mut dice = || {
        seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
        (seed >> 40) as f32 / (1u64 << 24) as f32
    };
    while t.leaves.positions.len() < 4 * 900 {
        let p = Vec3::new(dice(), dice(), dice()) * 2.0 - 1.0;
        if p.length() < 1.0 {
            t.leaf((p * 40.0 + Vec3::Z * 60.0).to_array(), 5.0, [0.3, 0.5, 0.1, 1.0]);
        }
    }
    let m = t.model();
    let f = m.frame().unwrap();
    // Half of each leaf is clear.
    let texels: Vec<[f32; 4]> = (0..64 * 64).map(|o| [1.0, 1.0, 1.0, if (o % 64) < 32 { 1.0 } else { 0.0 }]).collect();
    let sheet = Sheet(vec![(64, 64, texels)]);
    let share = |side: usize| {
        let n: usize = (0..HEADINGS).map(|k| m.view(&f, k, side, None, &sheet).colours.iter().filter(|c| c[3] > 0.0).count()).sum();
        n as f32 / (HEADINGS * side * side) as f32
    };
    let shares: Vec<f32> = (0..LEVELS).map(|i| share(SIDE >> i)).collect();
    println!("covered at 64, 32, 16 and 8 texels: {shares:?}");
    assert!(shares[0] > 0.1);
    for s in &shares[1..3] {
        assert!((s / shares[0] - 1.0).abs() < 0.35, "{shares:?}");
    }
    let t0 = Instant::now();
    let p = m.picture(None, &sheet).unwrap();
    println!("a picture in {:.1} ms", t0.elapsed().as_secs_f64() * 1e3);
    let bytes: usize = (0..LEVELS).map(|i| 4 * (ACROSS * (SIDE >> i)).pow(2)).sum();
    assert_eq!((p.colours.len(), p.normals.len()), (bytes, bytes));
    assert!(Picture::image(p.colours.clone(), TextureFormat::Rgba8UnormSrgb).is_some_and(|i| i.texture_descriptor.mip_level_count == LEVELS as u32));
    // The rims between the views are clear in every level.
    let mut at = 0;
    for side in (0..LEVELS).map(|i| SIDE >> i) {
        let row = ACROSS * side;
        for o in 0..row * row {
            if [o % row % side, o / row % side].iter().any(|i| *i == 0 || *i == side - 1) {
                assert_eq!(p.colours[at + 4 * o + 3], 0);
            }
        }
        at += 4 * row * row;
    }
}

#[test]
fn the_card_stands_where_the_picture_was_taken_and_the_shader_has_the_same_figures() {
    let f = Frame { half: 3.0, low: -1.0, high: 7.0 };
    let m = card_mesh(&f);
    let (uv, place) = (pairs(&m, Mesh::ATTRIBUTE_UV_0), pairs(&m, Mesh::ATTRIBUTE_UV_1));
    assert_eq!(uv.len(), 4 * PIECES * PIECES);
    for (i, (uv, p)) in uv.iter().zip(&place).enumerate() {
        // tree.wesl `far_uv`.
        let piece = (uv[0] * 0.5).floor();
        // (A piece's right edge at the view's own right edge is 1, not the next piece's 0.)
        assert_eq!(piece as usize, i / 4);
        let u = uv[0] - 2.0 * piece;
        assert!((0.0..=1.0).contains(&u) && (0.0..=1.0).contains(&uv[1]));
        assert_eq!(*p, [(2.0 * u - 1.0) * f.half, f.high + uv[1] * (f.low - f.high)]);
    }
    let shader = include_str!("tree.wesl");
    assert!(shader.contains(&format!("const FAR_HEADINGS: f32 = {:?};", HEADINGS as f32)));
    assert!(shader.contains(&format!("const FAR_ACROSS: u32 = {ACROSS}u;")));
    assert_eq!(ACROSS * ACROSS, HEADINGS);
}

#[test]
fn the_card_is_for_small_far_trees_and_does_not_flicker() {
    let d = 8000.0;
    assert!(wants_card(TAKEN - 1.0, d, 0.0, false));
    // Between the two sizes it stays as it is.
    assert!(!wants_card(TAKEN + 1.0, d, 0.0, false) && wants_card(TAKEN + 1.0, d, 0.0, true));
    assert!(!wants_card(LEFT + 1.0, d, 0.0, true));
    // Near, however small: a sapling. And from far above.
    assert!(!wants_card(5.0, NEAREST - 1.0, 0.0, false) && wants_card(5.0, NEAREST - 1.0, 0.0, true));
    assert!(!wants_card(5.0, 0.8 * NEAREST, 0.0, true));
    assert!(!wants_card(20.0, d, 0.5 * d, false) && wants_card(20.0, d, -d, false));
}

#[test]
fn a_sheet_is_read_as_the_graphics_card_reads_it() {
    let black_white: Vec<[f32; 4]> = [[0.0, 0.0, 0.0, 1.0], [1.0, 1.0, 1.0, 1.0]].to_vec();
    let s = Sheet(vec![(2, 1, black_white), (1, 1, vec![[0.5, 0.5, 0.5, 1.0]])]);
    assert_eq!(s.at([0.25, 0.5], 1.0)[0], 0.0);
    assert_eq!(s.at([0.75, 0.5], 1.0)[0], 1.0);
    assert_eq!(s.at([0.5, 0.5], 1.0)[0], 0.5);
    assert_eq!(s.at([1.25, 0.5], 1.0)[0], 0.0, "it repeats");
    assert_eq!(s.at([0.75, 0.5], 2.0)[0], 0.5, "the smaller level");
    assert_eq!(s.at([0.75, 0.5], 64.0)[0], 0.5);
    assert!((s.at([0.75, 0.5], 2f32.sqrt())[0] - 0.75).abs() < 1e-6, "half way between them");
}
