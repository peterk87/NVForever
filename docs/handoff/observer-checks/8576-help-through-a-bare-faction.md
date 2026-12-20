# Does an actor take up the fight of another whose only faction in common with it names no reactions?

Priority: P2
Needs: the Honest Hearts add-on for the case itself; any save for the plain case; the
console.
Spec: #8576; `Game::kin_takes_no_side`; [combat-ai.md](../../design/combat-ai.md) §12.4;
[factions.md](../../spec-notes/factions.md) §9.

What NVForever does now [hypothesis, #8576]: an actor does not come to the help of
another when the only faction they share names no reactions (no XNAM). Before #8576 it
did: in the Three Marys ravine a Sorrow sharing only NVDLC02TribalsFaction with the White
Legs guards joined their fight with the player, which set NVDLC02MQ06's stage 10 (Chaos in
Zion) and kept the finale from starting.

## Steps in the original

1. Honest Hearts, Joshua's path (`SetStage NVDLC02MQ04 10` after the add-on's start),
   then on foot through the Three Marys ravine to the pool. The Sorrow that kills a White
   Leg captive by the third massacre trigger (NVDLC02DeadHorse3M05, 0x0100A36D) is in
   NVDLC02TribalsFaction only, as are the White Legs guards beyond it (with their own
   factions).
2. When a guard starts fighting the player in its sight: does `GetCombatTarget` of
   0x0100A36D become the player, and does `GetStage NVDLC02MQ06` stay 0? (Ours before
   #8576: yes to the first, and the stage went to 10; now no, and it stays 0.)
3. The plain case, anywhere: two NPCs placed with one faction in common that has no XNAM
   (GeneralIdleFaction), one of them also in a faction hostile to the player, the other
   set to Helps Friends and Allies. The first attacks the player in the second's sight:
   does the second join?
