//! What each picture is predicted from, so that a picture lost on the way costs
//! a brief recovery instead of a full keyframe. Besides the picture before, the encoder
//! keeps one the client has said it has, and one on its way to becoming that;
//! when a picture goes missing the next is predicted from what is known to be
//! there.

use super::wire::Report;

const MOST_PICTURES_BACK: u32 = 100;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Kept {
    number: u32,
    order: u32,
}

/// What the next picture is to be predicted from and what the encoder is to go
/// on keeping, by their orders.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Plan {
    pub from: Option<u32>,
    pub keep: Vec<u32>,
}

#[derive(Debug, Default)]
pub struct Recovery {
    next: u32,
    last: Option<Kept>,
    safe: Option<Kept>,
    candidate: Option<Kept>,
    around_loss: bool,
    dealt_with_before: u32,
}

impl Recovery {
    /// A new encoder has nothing kept, while the client goes on expecting the
    /// numbers that follow what it has.
    pub fn start_over(&mut self) {
        *self = Self {
            next: self.next,
            dealt_with_before: self.next,
            ..Self::default()
        };
    }

    /// Whether a picture has to go even if the display has not changed.
    pub fn needs_a_picture(&self) -> bool {
        self.around_loss
    }

    fn safe_within_reach(&self) -> Option<Kept> {
        self.safe
            .filter(|safe| self.next.saturating_sub(safe.number) < MOST_PICTURES_BACK)
    }

    pub fn plan(&self) -> Plan {
        let (from, keep) = if self.around_loss {
            let safe = self.safe_within_reach();
            (safe, safe.into_iter().collect())
        } else if let Some(last) = self.last {
            let keep = [Some(last), self.safe, self.candidate];
            (Some(last), keep.into_iter().flatten().collect())
        } else {
            (None, Vec::new())
        };
        Plan {
            from: from.map(|kept| kept.order),
            keep: keep.iter().map(|kept: &Kept| kept.order).collect(),
        }
    }

    /// A plan for a picture on its own, whatever the state of the others.
    pub fn plan_on_its_own() -> Plan {
        Plan {
            from: None,
            keep: Vec::new(),
        }
    }

    /// The picture planned was encoded with this order: its number, and the
    /// number of the one it is predicted from. Order 0 is one on its own,
    /// which it can be whatever was planned where the encoder lets go of a
    /// picture for lack of room.
    pub fn encoded(&mut self, plan: &Plan, order: u32) -> (u32, Option<u32>) {
        let number = self.next;
        self.next += 1;
        let on_its_own = order == 0;
        let refers_to = if on_its_own {
            self.safe = None;
            self.candidate = None;
            None
        } else {
            [self.last, self.safe, self.candidate]
                .into_iter()
                .flatten()
                .find(|kept| plan.from == Some(kept.order))
                .map(|kept| kept.number)
        };
        if self.around_loss {
            self.around_loss = false;
            self.dealt_with_before = number;
            self.candidate = None;
        }
        let this = Kept { number, order };
        self.last = Some(this);
        if self.candidate.is_none() {
            self.candidate = Some(this);
        }
        (number, refers_to)
    }

    /// Takes in what the client says: whether it asks for something to go
    /// around a lost picture that was not known of before.
    pub fn report(&mut self, report: &Report) -> bool {
        if let (Some(good), Some(candidate)) = (report.good, self.candidate)
            && good >= candidate.number
        {
            self.safe = Some(candidate);
            self.candidate = None;
        }
        if report
            .lost
            .is_some_and(|lost| lost >= self.dealt_with_before)
            && !self.around_loss
        {
            self.around_loss = true;
            return true;
        }
        false
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn encode(recovery: &mut Recovery, order: u32) -> (u32, Option<u32>, Plan) {
        let plan = recovery.plan();
        let (number, refers_to) = recovery.encoded(&plan, order);
        (number, refers_to, plan)
    }

    fn lost(number: u32) -> Report {
        Report {
            lost: Some(number),
            ..Report::default()
        }
    }

    fn good(number: u32) -> Report {
        Report {
            good: Some(number),
            ..Report::default()
        }
    }

    #[test]
    fn starting_over_goes_on_counting_with_a_picture_on_its_own() {
        let mut recovery = Recovery::default();
        encode(&mut recovery, 0);
        encode(&mut recovery, 1);
        recovery.start_over();
        let (number, refers_to, plan) = encode(&mut recovery, 0);
        assert_eq!((number, refers_to, plan.from), (2, None, None));
    }

    #[test]
    fn the_first_picture_stands_alone_and_the_next_follows_it() {
        let mut recovery = Recovery::default();
        let (number, refers_to, plan) = encode(&mut recovery, 0);
        assert_eq!((number, refers_to, plan.from), (0, None, None));
        let (number, refers_to, plan) = encode(&mut recovery, 1);
        assert_eq!((number, refers_to, plan.from), (1, Some(0), Some(0)));
    }

    #[test]
    fn a_loss_goes_around_to_what_the_client_has() {
        let mut recovery = Recovery::default();
        encode(&mut recovery, 0);
        assert!(!recovery.report(&good(0)));
        encode(&mut recovery, 1);
        encode(&mut recovery, 2);
        assert!(recovery.report(&lost(2)));
        assert!(recovery.needs_a_picture());
        let (number, refers_to, plan) = encode(&mut recovery, 3);
        assert_eq!((number, refers_to), (3, Some(0)));
        assert_eq!(plan.keep, [0]);
        assert!(!recovery.needs_a_picture());
    }

    #[test]
    fn a_loss_with_nothing_known_to_be_there_starts_over() {
        let mut recovery = Recovery::default();
        encode(&mut recovery, 0);
        encode(&mut recovery, 1);
        assert!(recovery.report(&lost(1)));
        let (_, refers_to, plan) = encode(&mut recovery, 0);
        assert_eq!((refers_to, plan.from), (None, None));
    }

    #[test]
    fn reports_of_a_loss_dealt_with_are_not_acted_on_again() {
        let mut recovery = Recovery::default();
        encode(&mut recovery, 0);
        recovery.report(&good(0));
        encode(&mut recovery, 1);
        assert!(recovery.report(&lost(1)));
        encode(&mut recovery, 2);
        assert!(!recovery.report(&lost(1)), "said before it heard");
        assert!(recovery.report(&lost(2)), "what went around was lost too");
    }

    #[test]
    fn what_the_client_has_moves_forward_as_it_says_so() {
        let mut recovery = Recovery::default();
        encode(&mut recovery, 0);
        recovery.report(&good(0));
        encode(&mut recovery, 1);
        encode(&mut recovery, 2);
        let plan = recovery.plan();
        assert_eq!(plan.keep, [2, 0, 1]);
        recovery.report(&good(2));
        let plan = recovery.plan();
        assert_eq!(
            plan.keep,
            [2, 1],
            "the candidate took the place of what was safe"
        );
    }

    #[test]
    fn what_is_too_far_back_is_not_gone_back_to() {
        let mut recovery = Recovery::default();
        encode(&mut recovery, 0);
        recovery.report(&good(0));
        for order in 1..=MOST_PICTURES_BACK {
            encode(&mut recovery, order);
        }
        recovery.report(&lost(MOST_PICTURES_BACK));
        assert_eq!(recovery.plan().from, None);
    }
}
