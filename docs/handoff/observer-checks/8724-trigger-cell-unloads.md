# Does an actor inside a trigger still get its OnTriggerLeave when it leaves while the trigger's cell is not loaded?

Priority: P2

Needs: any save that can reach Hidden Valley Bunker L1 on friendly terms; unattended
(console only); no screenshots.

Spec: #8724, `docs/spec-notes/trigger-occupancy.md` §2.

Ours [design]: an actor (not the player) inside a trigger whose cell unloads is kept as
inside. When the cell is loaded again, one still touching the volume gets no second
OnTriggerEnter, and one that is elsewhere by then gets its OnTriggerLeave on that frame.
Before #8724 the pair was dropped at the unload and the Leave never ran, which left Hidden
Valley's Paladins undressed (the dormitory's trigger 0x000E297E takes their power armour
off on the way to bed and puts it back in OnTriggerLeave) [observed in NVForever: smoke
scenario `hv-paladins-dressed`].

In the original:

1. `coc HiddenValley01`, `set gamehour to 17` (the Paladins' sleep package runs 15:00 to
   23:00). `000E2975.moveto 000E298B` and `000E2979.moveto 000E298B` (the sleep marker,
   inside the trigger). After 5 s read `000E2975.GetEquipped 000EE68D` and the same on
   000E2979 (expected 0: the trigger undressed them) and
   `000E2975.GetIsCurrentPackage HVPaladinDaySleep`.
2. `coc HiddenValley02`, `set gamehour to 23.5`, wait 5 s, `coc HiddenValley01`.
3. At once, then 10 s and 30 s later: `GetEquipped 000EE68D`, `GetPos x`, `GetPos y` and
   `GetIsCurrentPackage HVPaladinDaySleep` on both.

Report: whether they wear the armour after the return and from when (at once, or only
after walking out of the dormitory, which says they were put back inside it), and where
they stood on the return. A second run that waits in HiddenValley02 for two game hours at
the default timescale instead of setting the clock (step 2), to see whether the original
runs the Leave while the cell is away.
