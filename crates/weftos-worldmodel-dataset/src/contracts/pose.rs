//! `pose` (ADR-111 section 1.3) with the C14 extension: `pitch_deg`, `roll_deg`, `pose_sigma`.

use super::field::{Check, Fields};
use super::{Class, Rejection};

/// Orientation components that may carry a 1-sigma, in `pose_sigma` key order.
const COMPONENTS: [&str; 3] = ["yaw_deg", "pitch_deg", "roll_deg"];

pub(super) fn check(f: &Fields<'_>) -> Check<()> {
    f.id("node_id")?;
    f.vec3("position", 1000.0)?;
    f.num_in_opt("yaw_deg", -360.0, 360.0)?;
    f.num_in_opt("pitch_deg", -90.0, 90.0)?;
    f.num_in_opt("roll_deg", -180.0, 180.0)?;
    if let Some(sigma) = f.object_opt("pose_sigma")? {
        let mut any = false;
        for key in COMPONENTS {
            if sigma.num_pos_opt(key, 180.0)?.is_some() {
                any = true;
                if !f.has(key) {
                    return Err(Rejection::new(
                        Class::Shape,
                        format!("`pose_sigma.{key}` needs `{key}` on the pose"),
                    ));
                }
            }
        }
        if !any {
            return Err(Rejection::new(
                Class::Shape,
                "`pose_sigma` holds none of yaw_deg, pitch_deg, roll_deg",
            ));
        }
    }
    Ok(())
}
