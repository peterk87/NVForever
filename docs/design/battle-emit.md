# Reuse model path storage when serving particle emitters

[design] Particle sources take fresh names in recycled strings each frame. Distance sorting, instance keys, spawn order and random draws stay the same. NVF_REUSE_EMIT_PATHS=0 restores cloning.
