//! Notices the host posts to the owner in a bot's own chat when a start found something the
//! owner should know (G2-5).

use bot_proto::ids::AgentId;

use super::{DELIVERY_ENTRY_KIND, Host, HostError, driver, now};

/// What the owner reads in a bot's chat when its data directory was gone at start.
pub const DATA_DIR_MISSING_NOTICE: &str = "data directory was missing; started empty";

/// The journal work name the roster notices are recorded under (no turn runs under it).
const ROSTER_WORK: &str = "roster";

impl Host {
    /// Posts [`DATA_DIR_MISSING_NOTICE`] in the chat of each bot the roster check had to
    /// quarantine and start again. The bot's store is already open and empty, so the notice
    /// is its first transcript entry; it is a delivery from the host, which is how the main
    /// transcript carries text for the owner.
    pub(super) fn post_data_missing_notices(&mut self, bots: &[AgentId]) -> Result<(), HostError> {
        let at = now().0;
        for bot in bots {
            let op = format!("notice-data-missing-{at}");
            self.journal(bot, |j| {
                j.store_mut().append_entry(
                    &format!("delivery-{op}"),
                    DELIVERY_ENTRY_KIND,
                    &[("content", DATA_DIR_MISSING_NOTICE), ("work", ROSTER_WORK)],
                    Some(&format!("transcript:{op}")),
                )
            })?
            .map_err(driver)?;
            crate::log(&format!("roster-notice bot={bot} text=data-dir-missing"));
        }
        Ok(())
    }
}
