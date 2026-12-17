# On-screen strings seen in the running original (o39, 2026-12-03; o40, 2026-12-12)

Under the rule of #5560 (LEGAL.md), a word the original shows that is not in the data files
may be used when it was seen on the original's screen in the running game. This page lists
what capture batches o39 (#5566) and o40 (#7613) saw. Each entry cites the private screenshot it was read from.
The pictures stay in the owner's private capture folder (`C:\fnv-private\capture\shots\`)
and are never committed.

How the shots were taken [observed]:
- `nvf_capture` jobs, run unattended by `tools/capture/capture_run.py` on the owner's install
  (xNVSE 6.4.9, game 1.4.0.525, English, 1280 × 720 window).
- Saves `nvftest` (Goodsprings, day 12; o40 found it standing in the general store) and
  `nvfBoone` (Boone hired).
- `{"screenshot": label}` steps, with the window kept in front.
- o40 clicked with the mouse from inside the game: JIP `SetCursorPos x y` (window pixels)
  and then xNVSE `TapKey 256` (the left button). The keyboard's arrow and Enter taps do not
  move the menus.
- Nothing was read out of `FalloutNV.exe` or its string tables. Each string below is what
  the picture shows.

Cite an entry as `[observed: screen-strings-observed.md, <shot>]`.

## Sneak words

Shown at the top centre while the player sneaks.

| Word | Colour | Situation | Shot |
|---|---|---|---|
| `[HIDDEN]` | HUD colour | alone, or 5,000 units from the mole rat after a while | `o39f_hud_words3.081.sneak_alone_04`, `.103.sneak_away_45` |
| `[DETECTED]` | HUD colour | 400 units in front of a Goodsprings settler, no hostility | `o39f_hud_words3.111.sneak_settler_01` |
| `[CAUTION]` | red | moved 5,000 units away from a mole rat that was in combat with the player, about 10 s later | `o39f_hud_words3.095.sneak_away_10` |
| `[DANGER]` | red | a mole rat in combat with the player, 500 units off | `o39f_hud_words3.086.sneak_hostile_03` |

## HUD messages (top left)

| Text | When | Shot |
|---|---|---|
| "Quest added" over the quest's name in capitals ("WHEEL OF FORTUNE") | `StartQuest VMS44` + `SetObjectiveDisplayed VMS44 10 1`; it showed about 16 s later, queued behind other messages | `o39d_hud_words2.029.quest_done_020` |
| "Quest completed" over the quest's name in capitals ("WHEEL OF FORTUNE") | `SetStage VMS44 10`, `SetObjectiveDisplayed VMS44 10 1`, then `SetStage VMS44 50` and `CompleteQuest VMS44`, the player at level 30 (no level-up menu); it showed within 2 s | `o40b_quest.018.a_done_02` |
| "You have discovered" over the place's name in capitals ("NEIL'S SHACK") | `player.MoveTo` onto `NeilsShackMapMarker` | `o39a_hud_words.025.discover_20` |

## Companion wheel (`nvfBoone`, menu 1075)

The title "Companion Commands" is always shown. The word for a segment appears in the box
under the title while the pointer is over that segment (placed with JIP `SetCursorPos`):

| Word | Shot (`o39g_wheel_hover.<step>.wheel_NN`) |
|---|---|
| "Be Aggressive" | `.019.wheel_02` |
| "Use Stimpak", with "HP 230/230" and "Stimpak 9" under the centre | `.025.wheel_04` |
| "Wait Here" | `.028.wheel_05` |
| "Talk To" | `.031.wheel_06` |
| "Back Up" | `.043.wheel_10` |
| "Keep Distance" | `.046.wheel_11` |
| "Open Inventory", with "Wg 17/145" under the centre | `.049.wheel_12` |
| "Use Melee", with the weapon's name under the centre | `.052.wheel_13` |

## Crosshair: the activation prompt and Living Anatomy

Run o40i: an actor placed with `PlaceAtMe` and `MoveTo player dx dy 0`, the player then
turned to the world heading of that offset with `SetAngle Z` (in a later step; turning in
the same step, from `GetHeadingAngle`, missed).

| Text | Situation | Shot |
|---|---|---|
| "E) Talk" over "Sunny Smiles", centred under the crosshair | a Sunny Smiles placed 110 units in front, third person | `o40i_target5.016.sunny_0` |
| "Gecko" under the red health bar, "HP:60 DT:0.00" under it, centred, in red | the perk `LivingAnatomy` added, a hostile gecko (`StartCombat player`) 220 units away, the view tilted down | `o40i_target5.049.gecko_3` |

## Pip-Boy STATS page

The Status page's top bar reads `LVL`, `HP`, `AP` and `XP` with their values. Its side tabs
read `CND`, `RAD` and `EFF`. The bottom row reads "Status — S.P.E.C.I.A.L. — Skills — Perks —
General". The buttons read STATS, ITEMS and DATA. Shot: `o39c_menus.007.pipboy_a`.

## Pause menu

Items, top to bottom: Continue, Save, Load, Settings, Help, Quit. MCM adds "Mod
Configuration" above them. Shot: `o39c_menus.017.pause_a`.

Quit (clicked with the mouse) asks, at the left of the screen's middle: "WARNING:  Any
unsaved progress will be lost." on one line, and under it "Are you sure you want to quit?"
beside the first of three answers, one under the other: Main Menu, Exit Game, Cancel. The
Quit item stays lit. Shot: `o40a_probe.059.quit_click`.

## Pip-Boy ITEMS page

Opened with F1 and a mouse click on the ITEMS button, the pointer over the first weapon (a
9mm Pistol). The top bar reads `Wg 93/200`, `HP 200/200`, `DT 0.0` and `Caps 18`. The
weapon's cards read `DAM` (dim: no ammunition), `WG 1.50`, `VAL 21`, `STR 2` and `CND`
with its bar, and the ammunition line `9mm (13/8)`. Over the picture: `Repair R)` (dim) and
`Mod X)`. The bottom row reads "Weapons — Apparel — Aid — Misc — Ammo". Shot:
`o40f_pip.017.items_row0`.

## Container menu

`rBox.Activate player 1` on a footlocker placed beside the player. The left list is headed
`ITEMS` with `Wg  93/200` under it, the right one by the container's name ("Footlocker"). At
the bottom right: `Take All A)` over `Exit E)`. Shot: `o40d_menus.007.container`.

## Help boxes

The first visit to a Pip-Boy page opens its help box (menu 1059; the Apparel one, by a click
on the ITEMS page's Apparel tab). Its title is the page's name, the text below, `Close E)` at
the bottom right and `VDSG MANUAL` after the symbol at the foot. Shot:
`o40f_pip.094.data_tab1_click`.

## Fast travel

A click on a World Map marker (`travel.rs` `OWN_QUESTION`, `Refusal::own_text`):

| Shown | When | Shot |
|---|---|---|
| "Do you want to travel to Goodsprings Cemetery?", over "Yes" and "No" | outside, at the cemetery, on the cemetery's marker | `o40n_travel_out.041.q_c00_click` |
| "You cannot fast travel from this location." | inside the Goodsprings store, on the Goodsprings marker; a HUD notice (the sad Vault Boy, top left), not a box | `o40k_travel.050.plain_m1_click` |

The hovered marker is named under its icon with its reputation, "Goodsprings (Neutral)"
(`o40k_travel.046.plain_m1_hover`); not compared with NVForever's map here.

## Key hints

Every menu seen writes its keyboard hints as the key's letter followed by `)`, after the
word:
- the level-up menu: "Reset R)" and "Done A)" (`o39i_quest_target.068.fp_target_01`);
- the Pip-Boy's Status page: "(9) Stimpak  S)" and "(3) Doctor's Bag  E)"
  (`o40a_probe.007.f1`);
- the Pip-Boy's ITEMS page: "Repair R)", "Mod X)" (`o40f_pip.017.items_row0`);
- the container menu: "Take All A)", "Exit E)" (`o40d_menus.007.container`);
- a help box: "Close E)" (`o40f_pip.094.data_tab1_click`).

## Not seen yet

- **The other fast-travel refusals** (in combat, enemies near, too heavy, in the air,
  not found). Runs o40l/o40m (a gecko set on the player; carry weight lowered by 400) and
  the second half of o40n did not open the Pip-Boy again: F1 sent right after
  `CloseAllMenus`, or during the gecko's attack, did nothing.
- **"Quest added", a second time.** In run o39k, `StartQuest VMS44` showed no message in
  40 s, so the console route is not reliable.
- **Key hints in the barter menu and a message box.** Not seen: `ShowBarterMenu` did not
  compile in the capture's console step, and `HelpBlackjack` (a message box) crashed the
  game. NVForever gives these menus the same "X)" shape as the menus seen above
  [hypothesis: the original writes every menu's keyboard hints alike].
- **The blackjack and lockpick help labels (#4761).** Not tried: the blackjack route
  crashed (above), and no lockpick run was made.

The desktop's own notifications (a chat app's pop-ups) appear in some shots, because the
picture is copied from the screen. Those shots are not cited.

Shots of anything in this list taken by hand in the original can be added here the same way.
