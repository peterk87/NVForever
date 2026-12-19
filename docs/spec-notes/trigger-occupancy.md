# Who is inside a trigger while its cell is not loaded

Issue #8724: Hidden Valley's Paladins walked the bunker in their underwear, armed.
The engine side is `engine/nvf-play/src/script_trigger.rs` (module notes, "Away") and
`crates/fnv-game/src/rewear.rs`.

## 1. The data: the Paladins' dormitory

All from FalloutNV.esm with `fnvtool esm decode` and `fnvtool script decompile`.

- [observed] The Paladins of Hidden Valley Bunker L1 (cell `HiddenValley01` 0x000D7506;
  bases such as `HVBrotherhoodOfSteelPaladinAAM` 0x000E2960 and `…AM` 0x000E2966, placed
  as 0x000E2975 and 0x000E2979) take their template's carried items (TPLT 0x0015E581,
  template flag "Inventory"): the leveled lists `HVPaladinWeapons` 0x0015B71B and
  `HVArmorBoS` 0x000E3414, count 1 each.
- [observed] `HVArmorBoS`: chance none 0, no flags, five level-1 entries: four times
  `HVArmorBoST51b` 0x0016188E and once `HVArmorBoST45d` 0x0016188F. Both are "Use All"
  lists of a body-armour list and a helmet list. Every body-armour entry of both
  (`CondHVPowerArmorBrotherhood` 0x00160081: levels 1, 8 and 16 at condition 0.45, 0.6
  and 0.75; `CondPowerArmorBrotherhood` 0x000B4179: level 1 at 0.15 to 0.45) is
  `ArmorPowerBrotherhoodOfSteelT51B` 0x000EE68D (Upper Body, Power Armor, Heavy, DT 25);
  the helmets are `ArmorPowerT51bHelmet` 0x000A6F78 and `ArmorPowerT45dHelmet`
  0x00014C08. So every Paladin gets the T-51b body armour and one of the two helmets,
  none of them broken.
- [observed] Their script `HVPaladinCharacterHelmetScript` 0x000E3410 takes the helmet
  off in OnLoad and OnCombatEnd (`UnequipItem <helmet> 1 1`) and puts helmet and body
  armour on in OnStartCombat.
- [observed] Their packages (the template's): `HVPaladinDaySleep` 0x000E2968, a Sleep
  package from 15:00 for 8 hours near the marker 0x000E298B (radius 1200); three target
  practice packages; `HVPaladinSandboxDay` from 23:00 for 16 hours.
- [observed] The dormitory is a trigger: reference 0x000E297E of the activator
  `HVPaladinLockersTrigger` 0x000E294C, a box primitive (bounds 559.5 × 329 × 207) at
  (2347.5, −5835, 14527), which holds the sleep marker and the Paladins' beds
  (0x000DA3DC, 0x000DA3C3). Its script `HVPaladinLockersScript` 0x000E299B:
  - OnTriggerEnter: an actor of `BrotherhoodSteelFaction` whose current package is
    `HVPaladinPatrolSleep` 0x000E2967 or `HVPaladinDaySleep` has its helmet and body
    armour taken off with `UnequipItem … 1 1` (NoEquipFlag set). The branch for an actor
    with the T-45d helmet names `ArmorPowerBrotherhoodOfSteelT45D` 0x00075201, which no
    list gives them, so those keep their body armour on [observed: the lists above].
  - OnTriggerLeave: the same actor, once its current package is neither sleep package,
    has the body armour put on with `EquipItem … 1 1`.

So a Paladin undresses on the way to bed and dresses when it walks out awake. Nothing
else in the masters puts the armour back but OnStartCombat.

## 2. The cause and the rule

- [observed in NVForever, main at edfe421a53, 2026-12-19] A fresh game in the bunker,
  a cell reset and a save and load all leave the Paladins wearing the armour: `inv`
  shows 0x000EE68D equipped on 0x000E2975, 0x000E2979, 0x000E2976, 0x000E3EF7 and
  Ramos. A fight (OnStartCombat, OnCombatEnd) leaves it on too.
- [observed in NVForever, same build] The failing case: a Paladin in the dormitory on
  its sleep package (armour off, as the script has it), the player goes to another
  floor (`HiddenValley01` unloads), the Paladin's package changes and it walks out
  unseen, the player comes back. The trigger's OnTriggerLeave never runs: the engine
  dropped the (trigger, actor) pair when the trigger's cell unloaded, and a pair it does
  not hold cannot leave. The Paladin carries its armour, locked off, for good. Smoke
  scenario `hv-paladins-dressed`.
- [design] The rule now: an actor inside a trigger whose cell unloads **stays inside**
  as far as the scripts know (the player excepted, who leaves it with a Leave, #2449).
  When the cell loads again, an actor still touching the volume is not entered a second
  time, and one that is not there any more leaves it then, OnTriggerLeave run. A
  trigger disabled or deleted in between is left without one. The pairs are saved.
- [hypothesis] What the original does at a trigger whose cell unloads with an actor
  inside is not known: observer check 8724-trigger-cell-unloads. The original does enter an actor again
  after a load (o43g, `script_trigger.rs` "Saves"), which NVForever does not copy.
- [observed: `fnvtool script decompile`] 75 scripts of FalloutNV.esm have an
  OnTriggerLeave block. The dormitory's is the only one that dresses an actor; others
  clear a flag kept for an NPC by name (`bHanlonOnBalcony`, `bHanlonInOffice`,
  `BennyIsInSuite`, `isKingInSuite`, Boone's `bInNest`, `bCurtisInTower`,
  `bHectorStealingWater`) or free something an actor was using (the firing range's
  lanes, `beingUsed`), and were skipped the same way when the actor left unseen.

## 3. Saves from before

- [design] A save made before this holds no pair for a trigger that was not loaded, so
  a Paladin already left undressed cannot be told from its lost Leave. Once, on the
  first frame after such a save loads, an actor is dressed again when all of this holds
  (`fnv_game::Game::rewear_script_stripped`): it is alive and no companion; it is in no
  trigger now; it wears nothing on the upper body; it still carries a piece of
  upper-body armour; and a script locked that piece off (UnequipItem's NoEquipFlag).
  The lock goes, as EquipItem takes it.
- [design] An actor the player undressed is told apart by the first two of those: what
  the player took, pickpocketed or looted is no longer carried, and nothing the player
  does sets the script's lock.
- [observed] In FalloutNV.esm the dormitory's script is the only `UnequipItem` with the
  flag on body armour of another actor; the others take off helmets (which stay off:
  not upper body), a weapon, and the player's own.
- A Paladin asleep in the dormitory of a cell not loaded when the save was made is
  dressed by this too; the dormitory enters it again when its cell loads and takes the
  armour off, as before the fix [design: accepted, it puts itself right].
