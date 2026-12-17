# What is left of a killed turret, and where does its explosion come from?

Priority: P2
Needs: a save at HELIOS One (`HELIOSOneTower`, the ceiling turret `VHeliosTurret2REF`
0x00099DB8) and one by a floor turret (the Fort's bunker Mark IV, or a `CrTurret01` placed
with `player.placeatme`); no Bloody Mess; a person at the keyboard; video or screenshots.
Spec: #8149, docs/spec-notes/turret-death.md.

NVForever now blows up every killed Immobile robot that carries a weapon (the turrets): its
explosion goes off, debris flies and the turret is removed, with no ragdoll and nothing to
search [observed: owner, 2026-12-14, #8149, that the original's turrets explode and
disappear; hypothesis: the rule that picks them, and the explosion of a floor turret]. A
ceiling turret takes its body part data's explodable torso's explosion and debris
(`LimbExplosionRobot`, `RobotGoreBits01` [observed: TurretCeilingBodyPartData,
dismemberment.md §2.6]); a floor turret's body part data has no part that can go, so it takes
the same robot explosion and 4 pieces of `RobotGoreBits01` by Editor ID [hypothesis].

What the data could settle and this session could not read (no game data on its machine):
the turret creatures' scripts (an OnDeath that places an explosion or disables the turret
would be the original's own way), and the CREA records' other fields. Read first, with
`fnvtool esm decode` and `fnvtool script decompile`: `CrTurretCeiling01`, `CrTurret01` and
their scripts, and whether the records carry destruction data (`DEST`); if one names the explosion, the spec note takes it and this check shrinks to
step 3.

In the original, without Bloody Mess:

1. Kill the HELIOS One ceiling turret with a pistol. Report what is seen: an explosion (its
   look and sound), debris (metal bits, how many, do they stay), and whether anything is left
   hanging or lying (a body, a gun).
2. The same for a floor turret (Mark IV). Report the same, and whether it explodes at all.
3. After each: aim at where it was. Can anything be searched (a "Search" prompt, an
   inventory with ammo)? Open the console, click where it was, and report what `getdisabled`
   and `getdead` say on its reference (`prid 00099DB8`).
4. Kill one with a weapon of On Hit No Dismember/Explode (a Ripper or a pulse grenade, if
   either is to hand) and report whether it still explodes.
