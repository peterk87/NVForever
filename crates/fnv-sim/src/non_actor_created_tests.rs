use super::*;

#[test]
fn non_actor_created_index_tracks_non_actors_and_ignores_dynamic_actors() {
    let mut forms = FormStore::default();
    let item_base = FormId(0x0001_0001);
    let npc_base = FormId(0x0001_0002);
    forms.sigs.insert(item_base, *b"MISC");
    forms.sigs.insert(npc_base, *b"NPC_");
    let placed = RefTable::default();
    let mut w = World::new(&forms, &placed, SimConfig::default());

    let epoch1 = w.created_epoch();
    let gen0 = w.non_actor_created_gen();
    assert_eq!(w.non_actor_created().count(), 0);

    // Placing an NPC dynamic ref must not enter non_actor_created or bump non_actor_created_gen.
    let npc_ref = w.place(npc_base, None, [0.0; 3], [0.0; 3], 1).unwrap();
    assert_eq!(w.non_actor_created_gen(), gen0);
    assert_eq!(w.non_actor_created().count(), 0);
    // Mutating the dynamic NPC via get() also leaves non_actor_created_gen unchanged.
    w.get(npc_ref).unwrap().pos[0] = 5.0;
    assert_eq!(w.non_actor_created_gen(), gen0);

    // Placing a non-actor dynamic ref enters non_actor_created and bumps non_actor_created_gen.
    let drop_ref = w.place(item_base, None, [1.0, 2.0, 3.0], [0.0; 3], 1).unwrap();
    let gen1 = w.non_actor_created_gen();
    assert!(gen1 > gen0);
    assert_eq!(w.non_actor_created().map(|(id, _)| id).collect::<Vec<_>>(), vec![drop_ref]);

    // Mutating the non-actor dynamic ref via get() bumps non_actor_created_gen.
    w.get(drop_ref).unwrap().pos[0] = 42.0;
    let gen2 = w.non_actor_created_gen();
    assert!(gen2 > gen1);

    // Moved about in its cell it is the same item.
    w.get_to_move(drop_ref).unwrap().pos[0] = 43.0;
    assert_eq!(w.non_actor_created_gen(), gen2);
    assert_eq!(w.peek(drop_ref).unwrap().pos[0], 43.0);

    // Snapshot & restore rebuilds non_actor_created (excluding actors) and assigns a fresh created_epoch.
    let snap = w.snapshot();
    let w2 = World::restore(&forms, &placed, &snap).unwrap();
    assert_ne!(w2.created_epoch(), epoch1);
    assert_eq!(w2.non_actor_created().map(|(id, _)| id).collect::<Vec<_>>(), vec![drop_ref]);
}

/// A created reference taken out whole leaves nothing in the indices, and its number can be
/// given to another; a placed reference's number and one never given are left alone.
#[test]
fn a_removed_created_reference_frees_its_number() {
    let mut forms = FormStore::default();
    let (item, other, cell) = (FormId(0x0001_0001), FormId(0x0001_0003), FormId(0x200));
    forms.sigs.insert(item, *b"MISC");
    forms.sigs.insert(other, *b"ACTI");
    let placed = RefTable::default();
    let mut w = World::new(&forms, &placed, SimConfig::default());
    let id = w.place(item, Some(cell), [1.0; 3], [0.0; 3], 3).unwrap();
    w.set_default_open(id, true).unwrap();
    let in_cell = |w: &World| {
        let mut out = Vec::new();
        w.changed_in_cell(cell, &mut out);
        out
    };
    assert_eq!(in_cell(&w), [id]);
    let (drawn, serial) = (w.non_actor_created_gen(), w.presence_serial());

    assert!(w.remove_created(id));
    assert!(w.peek(id).is_none() && w.get(id).is_err());
    assert_eq!((w.created().count(), w.non_actor_created().count()), (0, 0));
    assert!(in_cell(&w).is_empty());
    assert!(w.non_actor_created_gen() != drawn && w.presence_serial() > serial, "the drawing and presence readers see it go");
    assert!(!w.remove_created(id), "once");
    assert!(!w.remove_created(FormId::PLAYER_REF));

    w.place_as(id, other, None, [2.0; 3], [0.0; 3]).unwrap();
    let s = w.peek(id).unwrap();
    assert_eq!((s.base, s.count, s.pos), (other, 1, [2.0; 3]));
    assert!(!w.default_open(id), "nothing of the old one is left");
}
