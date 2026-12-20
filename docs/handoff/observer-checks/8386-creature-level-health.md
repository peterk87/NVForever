# Is a levelled creature's Health its DATA Health times its level, and is its level rounded or cut off?

Priority: P1
Needs: a save with ED-E (or Rex, or Lily) as a companion, unattended or a person at the
console; the console's output (a screenshot is enough). No add-on.
Spec: #8386; docs/spec-notes/combat-rules.md §9 (the creature's health and the level).

What NVForever does now [hypothesis, #8386]: a creature whose ACBS has "PC Level Mult"
has its DATA Health times its level as its maximum health: ED-E (DATA Health 18, level the
player's × 0.75 within 10 to 40) has 180 at level 10. A fixed-level creature keeps its DATA
Health. The evidence: FalloutNV.esm's levelled creatures hold about a tenth of what the
fixed-level ones of their kind hold (Black Mountain nightkin 18 at levels 14 to 18 against
175 to 360 for the fixed nightkin), and one companion guide gives Lily 240, 528 and 888 at
levels 10, 22 and 37 (24 × the level). The GECK wiki's Stats Tab - Creatures says nothing of
a level.

The level is the player's level × the multiplier rounded to the nearest whole number
[hypothesis]: at player level 30, ED-E is level 23 (0.75 × 30 = 22.5). The same guide's
levels (22 at 30, 37 at 50) suggest the original cuts the fraction off and makes her 22.
That rounding is used for every levelled actor (NPCs' health and XP too), so it is left as
it is until this check answers.

## Steps in the original

1. With ED-E following, at a player level where 0.75 × the level is a whole number (for
   example 20, or `player.setlevel 20` — note it if the console was used): click her in the
   console and run `getlevel`, `getav health` and `getbaseav health`.
2. The same at a player level where 0.75 × the level ends in .5 (for example 30, or 14).
3. The same on one fixed-level creature (any wild gecko or giant rat) for comparison, with
   its record's Health (from xEdit or the GECK).
4. Report the three numbers for each, and the player levels used. Rex (DATA Health 22) or
   Lily (24) do as well as ED-E (18).
