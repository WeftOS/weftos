//! The completion decision table and redrive (TR-2, TR-21), applied at settle. Node N03
//! (lane A).

/// What a turn owes when it ends (TR-21 "completion is defined by mode").
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Obligation {
    /// Owes the owner a delivery: owner 1:1, routine, an agent-message wake on behalf of the
    /// owner's dispatcher, a revival carrying an open todo, and the redrive turn itself.
    Delivery,
    /// A revival carrying one or more todo results (spec 11 TK-17): classified by the rows,
    /// but this table schedules no redrive of its own; each todo's redrive is TK-17's.
    TodoRevival,
    /// An executor or subagent: completes by reporting to its parent.
    Child,
    /// A room-member turn: completes by publishing or passing.
    RoomMember,
    /// A revival or agent-message wake without a delivery obligation: silence is allowed.
    None,
}

/// How the turn stopped.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Stop {
    /// It ran to a normal end.
    Normal,
    /// The owner cancelled.
    OwnerCancel,
    /// Superseded, quiesced, crashed or stopped by the watchdog (TR-29 handles it).
    Interrupted,
    /// An intentional stop to wait for the owner (widget or a parking approval, TR-31).
    WaitingOnOwner,
    /// A non-retryable error, retry exhaustion or the step cap.
    Failed,
}

/// Whether a silent ending is allowed (a routine that found nothing).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Silence {
    /// Not allowed.
    NotAllowed,
    /// Allowed.
    Allowed,
}

/// Whether this turn is the automatic redrive of an earlier silent turn.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Redriven {
    /// An ordinary turn.
    No,
    /// The redrive turn.
    Yes,
}

/// Everything the table looks at (TR-21).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Ending {
    /// What the turn owes.
    pub obligation: Obligation,
    /// How it stopped.
    pub stop: Stop,
    /// Accepted deliveries.
    pub accepted: u32,
    /// Rejected deliveries.
    pub rejected: u32,
    /// Whether a reaction was made.
    pub reacted: bool,
    /// Tool calls made.
    pub tool_calls: u32,
    /// Whether the model produced private text.
    pub private_text: bool,
    /// An acknowledgement delivery was followed by work left unfinished (tool results neither
    /// delivered nor errored, or private text only) with no background hand-off (TR-2).
    pub unfinished_after_ack: bool,
    /// The child ended with a final report text (child mode).
    pub child_report: bool,
    /// Silence allowed.
    pub silence: Silence,
    /// Whether this is the redrive turn.
    pub redriven: Redriven,
}

/// A turn's classification (TR-21).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Class {
    /// Row 1.
    Cancelled,
    /// Row 2: handled by TR-29.
    Interrupted,
    /// Row 3.
    Waiting,
    /// Row 4: the owner sees a failure notice.
    Failed,
    /// Row 5.
    AnsweredSilently,
    /// Row 6.
    Answered,
    /// Row 7: a reaction only.
    AnsweredByReaction,
    /// Rows 8 and 10: ended silently (TR-2).
    EndedSilently,
    /// Rows 9, 11 and 12.
    NotAnswered,
    /// A child's completion to its parent.
    ChildCompleted {
        /// Whether its report was empty (stated as such in the result).
        empty_report: bool,
    },
    /// A child's failed completion.
    ChildFailed,
    /// A room member published.
    Published,
    /// A room member passed.
    Pass,
    /// A failed member turn (room failure path of spec 05 GR-7, GR-12).
    MemberFailed,
}

/// What follows the classification.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum FollowUp {
    /// Nothing.
    None,
    /// One automatic redrive on the background lane (hidden turn).
    Redrive,
    /// The owner sees the notice that the bot ended without answering; nothing further.
    UnansweredNotice,
    /// The owner sees a failure notice (stating that earlier output, if any, was partial).
    FailureNotice {
        /// Whether something was delivered before the failure.
        partial: bool,
    },
}

/// The decision at settle.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Decision {
    /// The table row (1 to 12) for turns that owe a delivery; 0 for the other modes.
    pub row: u8,
    /// The classification.
    pub class: Class,
    /// What follows.
    pub follow_up: FollowUp,
    /// The TR-2 silent-end flag of the result.
    pub silent_end: bool,
}

/// Applies the completion table: rows in order, first match wins (TR-21).
#[must_use]
pub fn decide(e: &Ending) -> Decision {
    match e.obligation {
        Obligation::Delivery => owed(e),
        Obligation::TodoRevival => {
            let mut d = owed(e);
            if d.follow_up == FollowUp::Redrive {
                d.follow_up = FollowUp::None;
            }
            d
        }
        Obligation::Child => other(match (e.stop, e.child_report) {
            (Stop::Failed, _) => Class::ChildFailed,
            (_, report) => Class::ChildCompleted {
                empty_report: !report,
            },
        }),
        Obligation::RoomMember => other(match e.stop {
            Stop::Failed => Class::MemberFailed,
            _ if e.accepted > 0 => Class::Published,
            _ => Class::Pass,
        }),
        Obligation::None => other(match e.stop {
            Stop::OwnerCancel => Class::Cancelled,
            Stop::Interrupted => Class::Interrupted,
            Stop::WaitingOnOwner => Class::Waiting,
            Stop::Failed => Class::Failed,
            Stop::Normal if e.accepted > 0 => Class::Answered,
            Stop::Normal => Class::AnsweredSilently,
        }),
    }
}

const fn other(class: Class) -> Decision {
    Decision {
        row: 0,
        class,
        follow_up: FollowUp::None,
        silent_end: false,
    }
}

fn owed(e: &Ending) -> Decision {
    let (row, class) = row_of(e);
    let silent_end = matches!(class, Class::EndedSilently);
    let redrive = matches!(row, 8..=12);
    let follow_up = match (class, e.redriven) {
        (Class::Failed, _) => FollowUp::FailureNotice {
            partial: e.accepted > 0,
        },
        // A redrive's unanswered notice wins over row 7 and over rows 8 to 12.
        (Class::AnsweredByReaction, Redriven::Yes) => FollowUp::UnansweredNotice,
        _ if redrive && e.redriven == Redriven::Yes => FollowUp::UnansweredNotice,
        _ if redrive => FollowUp::Redrive,
        _ => FollowUp::None,
    };
    Decision {
        row,
        class,
        follow_up,
        silent_end,
    }
}

fn row_of(e: &Ending) -> (u8, Class) {
    let silence_ok = e.silence == Silence::Allowed && e.redriven == Redriven::No;
    match e.stop {
        Stop::OwnerCancel => return (1, Class::Cancelled),
        Stop::Interrupted => return (2, Class::Interrupted),
        Stop::WaitingOnOwner => return (3, Class::Waiting),
        Stop::Failed => return (4, Class::Failed),
        Stop::Normal => {}
    }
    let nothing = e.accepted == 0 && !e.reacted;
    if nothing && silence_ok {
        return (5, Class::AnsweredSilently);
    }
    if e.accepted > 0 && !e.unfinished_after_ack {
        return (6, Class::Answered);
    }
    if e.accepted == 0 && e.reacted {
        return (7, Class::AnsweredByReaction);
    }
    if e.accepted > 0 && e.unfinished_after_ack {
        return (8, Class::EndedSilently);
    }
    if e.accepted == 0 && e.rejected > 0 {
        return (9, Class::NotAnswered);
    }
    if e.tool_calls > 0 {
        return (10, Class::EndedSilently);
    }
    if e.tool_calls == 0 {
        // Private text only, or an empty completion.
        return (11, Class::NotAnswered);
    }
    (12, Class::NotAnswered)
}
