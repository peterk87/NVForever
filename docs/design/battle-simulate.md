# Advance particles in free flight without checking forces per particle

[design] NVF_PARTICLE_DRIFT=0 restores the general simulation loop. The fast loop requires all force and collider lists to be empty and no strip. The test is made on the current definition each step.
