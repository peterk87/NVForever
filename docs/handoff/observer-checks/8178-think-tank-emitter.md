# Where does the Think Tank's Sonic Emitter hand-over break in NVForever?

Priority: P1 (Old World Blues: without the emitter X-8's Advanced test, the Sonic Emitter
Upgrade and every force field in Big MT are out of reach)
Needs: OldWorldBlues.esm (the owner's install, read-only) and `fnvtool`; for step 4 the
original, a new Old World Blues game at the Think Tank's first talk, a person at the
keyboard.
Spec: #8178 (player report R-7Z7TEHEQ); [dialogue.md](../../spec-notes/dialogue.md) §1.2
(shared lines), §3.4 (follow-ups), §4 (priority).

The path, from the issue's decode of OldWorldBlues.esm [documented: #8178, fnvtool script
decompile / esm decode]: agreeing to help (Topic031, INFO 0x0101355E) → its follow-up
0x0101131D (Topic000/001/008) → through 0x01014330 the closing choices (0x01014328 and
0x01014323), which have no line of
their own and share [0x0101356E, 0x010153F9, 0x01013559] → 0x010153F9 (Say Once, another
member through ANAM) opens the scene → its last line 0x010153FC offers 0x010153E8,
0x010153E6, 0x010153E7 → the 15-line follow-up chain 0x010153FD … 0x0101540B, whose last
line's (0x0101540B) end script gives the player the Sonic Emitter and its ammunition.

What NVForever does with that shape [observed: the synthetic copy in
`crates/fnv-game/tests/dialogue/sonic_emitter_scene.rs`, #8178]: the closing choice says
the Say Once scene line (the gate line is past once NVDLC03MQ02 is 10), the scene offers
its three choices, each of them walks all 15 chain lines with alternating fixed speakers
said through Dr. Klein (GetIsID), and the last end script runs. So the break is in a detail
of the data the issue does not quote, or in how the player got there. Each rule below would
turn the path off (the same file pins NVForever's behaviour for 1 and for a Goodbye scene
line); check them against the data first (no game run needed):

1. **Is 0x010153F9 the follow-up (TCFU) of any line?** `fnvtool dialogue lines --all`
   and search the follow-ups. If it is, `Game::select_choice_line` passes it over while
   another line of the topic can be said (the Topic001 rule, observer check 37,
   dialogue.md §3.4), so the closing choices always say the fallback 0x01013559 and the
   scene never plays. Same question for 0x0101356E.
2. **The owning quests' priorities** of 0x0101356E, 0x010153F9 and 0x01013559
   (`fnvtool dialogue lines --topic <closing topic>`): `GameData::lines_tried` sorts shared
   lines by their own quest's priority (dialogue.md §1.2), so a fallback of a higher
   priority quest comes first. Also the INFX indices of the three pairs and their QSTI.
3. **Every line from 0x010153F9 to 0x0101540B**: the Goodbye flag (a Goodbye line ends the
   talk before its follow-ups, `Game::finish_line`), Say Once, its conditions (and its
   quest's) for Dr. Klein as speaker and the player as target (a line with a fixed speaker
   and no GetIsID / group condition of its own or of its quest is refused for Klein,
   `Game::fixed_speaker_refuses`), choices next to follow-ups (§3.4). `fnvtool dialogue
   talk` with Dr. Klein after Topic031 shows which line each step takes.
4. **In the original**: after agreeing to help (Topic031), pick Topic000 (or 001/008) until the closing
   choices; pick the first of them (topic 0x01014328); note each speaker; when the talk
   ends, `player.GetItemCount NVDLC03WeapSonicGunRevelation` (expect 1) and
   `GetStage NVDLC03SonicEmitterQuest` once 0x010153E3/0x010153E4 have been asked (expect
   10). Then, in a second run, leave the talk with Tab where it allows (at 0x0101131D's
   choices or the closing choices) and talk to Dr. Klein again: is the scene still
   reachable, and from which choice?

Report the answers to 1–3 in the issue; the rule that bites is the engine fix, with the
real chain run by a headless walkthrough that checks the item count after the scene (the
existing `old-world-blues*.actions.json` end the talk after Topic031 or give the emitter
with `add_item`).
