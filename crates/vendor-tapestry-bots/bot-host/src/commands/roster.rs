//! `mesh.bot.roster`: the bots this host runs, each with its run state (GW-19, UI-1).
//!
//! The rows come from the host's directory ([`HostServices::directory`]); the run state of a
//! row is read from the run book, so a bot with a queued or running turn shows as such. The
//! host is the owner's single node, so every bot is online and the front door is its CoS.

use bot_proto::ids::{DurationMs, NodeId, PrincipalId, Seq, TimestampMs};
use bot_proto::roster::{DataAge, FrontDoor, Presence, Roster, RosterEntry};
use serde::Deserialize;

use super::{Answer, CommandError, Commands, Envelope, HostServices, Redactor, parse_args};
use crate::ledger::AcceptStore;
use crate::transport::Grant;

/// The node id the roster gives the host's own node.
pub const LOCAL_NODE: &str = "local";

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct RosterArgs {
    #[serde(default)]
    principal: Option<PrincipalId>,
}

impl<S: AcceptStore, H: HostServices, R: Redactor> Commands<S, H, R> {
    pub(super) fn roster(
        &self,
        env: &Envelope,
        grant: &Grant,
        now: TimestampMs,
    ) -> Result<Answer, CommandError> {
        let args: RosterArgs = parse_args(&env.args)?;
        if args.principal.as_ref().is_some_and(|p| *p != env.principal) {
            return Err(CommandError::IdentityMismatch { field: "principal" });
        }
        let fresh = DataAge {
            age: DurationMs(0),
            as_of: now,
        };
        let entries: Vec<RosterEntry> = self
            .services
            .directory()
            .into_iter()
            .filter(|agent| grant.covers(&agent.id))
            .map(|agent| RosterEntry {
                run_state: self.runs.run_state_of(&agent.id),
                agent,
                presence: Presence::Online,
                last_seen: Some(now),
                data_age: fresh,
            })
            .collect();
        let cos = self.services.cos();
        let front_doors = match (
            entries.iter().any(|e| e.agent.id == cos),
            NodeId::new(LOCAL_NODE),
        ) {
            (true, Ok(node)) => vec![FrontDoor {
                principal: self.owner.clone(),
                cos,
                node,
                since_seq: Seq(0),
                data_age: fresh,
            }],
            _ => Vec::new(),
        };
        Ok(Answer::Roster(Roster {
            entries,
            front_doors,
        }))
    }
}
