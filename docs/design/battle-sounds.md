# Keep two footstep flags and reuse the actor sound list

[design] NVF_ACTOR_FOOT_KEYS=0 restores the per-actor sound vector and footstep hash sets. The sides reset independently for each actor, including inaudible actors with a footstep hook.
