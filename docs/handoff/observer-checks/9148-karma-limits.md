# Which karma changes stop at −1000 and +1000, and what does a high-karma player's Speech challenge show?

Priority: P2
Needs: the original with xNVSE, any save, unattended, for steps 1 to 5 (step 3 also a
screenshot or video of the corner); TTW and a save at the AntAgonizer (quest MS02) for step 6
Spec: #9148, [crime-karma.md](../../spec-notes/crime-karma.md) §4,
[dialogue.md](../../spec-notes/dialogue.md) (percentage speech challenges)

`RewardKarma -500` at −1000 stays at −1000 and `RewardKarmaAlt 500` from 750 gives 1000
[observed: probe `w6d8_29`]. Ours stops every kill, theft, picked pocket, opened lock and
RewardKarma there, and leaves SetActorValue, ModActorValue and ForceActorValue on Karma
unlimited [hypothesis].

In the original, reading `player.GetAV Karma` after each step:

1. `player.SetAV Karma 3000`. Then `RewardKarma 10`; then from 3000 again `RewardKarma -10`.
2. `player.SetAV Karma 900`, then `player.ModAV Karma 500`; the same with
   `player.ForceAV Karma 3000`.
3. `player.SetAV Karma 1000`, then kill an Evil actor (+100). Is there a corner message or
   a sound although karma cannot rise?
4. `player.SetAV Karma -998`, then steal something unseen (−5).
5. `player.SetAV Karma 3000`, save, load.
6. TTW, a character with Speech 100, Charisma 6 and karma 1000: the percentage on the
   AntAgonizer's [Speech] line that asks for retirement. Then the same after
   `player.SetAV Karma 0`. Also read her `GetAV Responsibility` and
   `GetDisposition player`, and her record's Disposition Base.

Report the karma after each step, whether step 3 showed or played anything, and step 6's
percentages with the values read. Ours for step 6, at her Responsibility 0 and Disposition
Base B with the weapon put away: (B − 20)% × 2 × the difficulty's factor (0.9 to 0.2), so 0%
up to B = 20.
