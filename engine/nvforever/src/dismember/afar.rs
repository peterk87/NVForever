//! Gore where no physics is loaded. Outdoors the physics is loaded in the player's square and
//! one ring round it (`nvf_play::phys::cells`), while actors are drawn, and shot, farther out.
//! A piece there has no body and nothing to land on: a body torn apart by a far shot left
//! nothing to be seen, as its pieces were taken for lost in the frame they were thrown. Such a
//! piece flies by itself instead, down to the land, and lies there; it has a body again once
//! the physics has its square ([`super::move_pieces`]). One that lies in a square the physics
//! lets go of stays lying in the same way, as long as the square is drawn [design].

use bevy::prelude::*;
use nvf_play::phys::{cells::Space, PhysState};

/// An actor's feet this far over the land stand on something the land's height does not tell
/// (a bridge, a roof): its pieces come down at the height of its feet, not under it [design].
const STANDS_OVER: f32 = 48.0;

/// A piece's box, in its own frame (game units), and its mass (kg).
#[derive(Clone, Copy, Debug)]
pub(super) struct PieceBody {
    pub half: Vec3,
    pub center: Vec3,
    pub mass: f32,
}

impl PieceBody {
    /// How far the lowest point of the box is under the piece's place, turned by `turn`.
    fn depth(&self, turn: Quat) -> f32 {
        let m = Mat3::from_quat(turn);
        let up = Vec3::new(m.x_axis.z, m.y_axis.z, m.z_axis.z);
        up.abs().dot(self.half) - up.dot(self.center)
    }

    /// The piece's height that has it lie on `ground`.
    pub fn height_on(&self, ground: f32, turn: Quat) -> f32 {
        ground + self.depth(turn)
    }
}

/// How a piece without a body moves (game units and radians per second).
#[derive(Clone, Copy, Debug)]
pub(super) struct Afar {
    pub linvel: Vec3,
    pub angvel: Vec3,
    /// It has come down.
    pub lying: bool,
}

impl Afar {
    /// `dt` seconds of its fall to `ground` (the height under a place); one `laid` there, not
    /// thrown, is down at once.
    pub fn fall(&mut self, t: &mut Transform, body: &PieceBody, (gravity, dt): (f32, f32), laid: bool, ground: impl Fn(Vec3) -> f32) {
        if self.lying {
            return;
        }
        if !laid {
            self.linvel.z -= gravity * dt;
            t.translation += self.linvel * dt;
            t.rotation = (Quat::from_scaled_axis(self.angvel * dt) * t.rotation).normalize();
        }
        let low = body.height_on(ground(t.translation), t.rotation);
        if laid || t.translation.z <= low {
            t.translation.z = low;
            *self = Afar { linvel: Vec3::ZERO, angvel: Vec3::ZERO, lying: true };
        }
    }
}

/// Whether `at` is outdoors in a square the physics has not loaded.
pub(super) fn no_physics_at(phys: &PhysState, at: [f32; 3]) -> bool {
    phys.space == Space::Exterior && !phys.ready_at(at)
}

/// What a piece thrown from `start` comes down on at `at`: the land there (`land`, a height by
/// place), or the height of the actor's `feet` where these stood on something over it; with
/// neither known, the height it was thrown from.
pub(super) fn ground(land: impl Fn(f32, f32) -> Option<f32>, at: Vec3, feet: Option<Vec3>, start: Vec3) -> f32 {
    let over = feet.filter(|f| land(f.x, f.y).is_none_or(|l| f.z - l > STANDS_OVER)).map(|f| f.z);
    match (land(at.x, at.y), over) {
        (Some(l), Some(f)) => l.max(f),
        (Some(h), None) | (None, Some(h)) => h,
        (None, None) => start.z,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const BODY: PieceBody = PieceBody { half: Vec3::new(4.0, 2.0, 1.0), center: Vec3::ZERO, mass: 0.5 };

    fn thrown(linvel: Vec3) -> Afar {
        Afar { linvel, angvel: Vec3::new(3.0, 1.0, 0.0), lying: false }
    }

    /// It rises, comes down on the slope under it with its box on the land, and stays.
    #[test]
    fn a_piece_without_physics_flies_down_to_the_land_and_lies() {
        let slope = |at: Vec3| 1000.0 + at.x * 0.5;
        let mut t = Transform::from_xyz(0.0, 0.0, 1040.0);
        let mut a = thrown(Vec3::new(200.0, 0.0, 150.0));
        a.fall(&mut t, &BODY, (686.0, 0.1), false, slope);
        assert!(t.translation.z > 1040.0 && t.translation.x > 0.0 && !a.lying);
        for _ in 0..200 {
            a.fall(&mut t, &BODY, (686.0, 1.0 / 60.0), false, slope);
        }
        assert!(a.lying);
        let under = t.translation.z - slope(t.translation);
        assert!(under >= 1.0 && under <= BODY.half.length(), "{under} over the land");
        let at = t;
        a.fall(&mut t, &BODY, (686.0, 1.0), false, slope);
        assert_eq!(t, at);
    }

    /// The clock stands behind the loading screen, which waits for what an OnLoad block laid.
    #[test]
    fn a_laid_piece_is_down_at_once() {
        let mut t = Transform::from_xyz(0.0, 0.0, 60.0);
        let mut a = thrown(Vec3::ZERO);
        a.fall(&mut t, &BODY, (686.0, 0.0), true, |_| 10.0);
        assert!(a.lying && t.translation.z == 11.0);
    }

    #[test]
    fn the_ground_is_the_land_or_what_the_actor_stood_on() {
        let land = |x: f32, _: f32| (x < 1000.0).then_some(100.0);
        let (at, start) = (Vec3::new(50.0, 0.0, 180.0), Vec3::new(0.0, 0.0, 170.0));
        assert_eq!(ground(land, at, Some(Vec3::new(0.0, 0.0, 110.0)), start), 100.0);
        assert_eq!(ground(land, at, Some(Vec3::new(0.0, 0.0, 400.0)), start), 400.0, "from a bridge");
        assert_eq!(ground(land, at, None, start), 100.0);
        assert_eq!(ground(land, Vec3::new(2000.0, 0.0, 0.0), None, start), 170.0, "no land known");
    }

    /// The box's lowest corner is on the ground however it is turned.
    #[test]
    fn a_turned_box_lies_on_its_lowest_corner() {
        assert_eq!(BODY.height_on(10.0, Quat::IDENTITY), 11.0);
        assert!((BODY.height_on(10.0, Quat::from_rotation_y(std::f32::consts::FRAC_PI_2)) - 14.0).abs() < 1e-4);
        let high = PieceBody { center: Vec3::new(0.0, 0.0, 5.0), ..BODY };
        assert_eq!(high.height_on(10.0, Quat::IDENTITY), 6.0);
    }
}
