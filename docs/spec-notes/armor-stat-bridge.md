# Armour figures set by scripts (`SetArmorDT`, `SetArmorArmorRating` -> combat)

## 1. The gap (#2272)

The extenders' armour setters change an ARMO field for the session, and the getter of the
same name reads the new value [documented: each function's GECK wiki page;
ext-last-core.md §11]. In NVForever they reached the world's item overrides, which scripts,
equipping and an NPC's choice of armour read. Combat kept the record's figures: after
`SetArmorDT 40` on the leather armour `GetArmorDT` gave 40, a hit on an actor wearing it
met the record's DT, and the Pip-Boy showed the record's DT [observed: NVForever,
Goodsprings general store]. That the original's fights use the changed base form is what
the functions are for [hypothesis: not captured for this note].

## 2. The sync

[design] `nvf_play::combat::script_armor_stats` lays the changes over the one table hits,
explosions, wear, the Pip-Boy, the repair menu and the weapon wheel read,
`CombatForms::armor`:

- It runs before `PlaySet::Activation` (attacks) and after `PlaySet::Scripts` before
  `PlaySet::Ui` (menus), and does nothing while `World::armor_override_revision` stands
  still. A script that sets the value a field already has does not move it.
- Each sync starts from the unscripted figures, so nothing adds up. Different figures of
  one armour combine, and the last value set to one stands, whichever mod set it.
- A `TempCloneForm` copy has no record. It gets its original's figures as they were when it
  was made, then its own changes; later changes to the original do not reach it, as with
  the getters (ext-last-core.md §11).
- Code Mods' runtime changes to the same armour stay underneath: they are built on the
  record (`CombatForms::original_armor`), and the script changes are laid on again after.
- Changes last as long as the getters keep them (the session).

## 3. The figures

DT, DR, full health and the slot mask. The setters take DR as the record stores it, percent
times 100 (`SetArmorArmorRating 2000` is 20 DR). A value past the DR field's range is
brought into it.

The slot mask counts for combat where a hit's place matters (the localized DT and DR
setting, which piece wears) and in the wearing rule for actors the world has not dressed.

Not in this sync: weight, class, power armour and playable flags, which have readers of
their own in the world (ext-last-core.md §11), and the item's value.
