//! A decoder for the quadrature output of the ANO scroll wheel.
//!
//! The wheel has two contacts, A and B. When the wheel turns, the pair (A, B)
//! goes through the Gray sequence 00 → 01 → 11 → 10 → 00 in one direction,
//! and in the opposite order in the other direction. Each valid transition is
//! one quarter of a cycle. The decoder adds the quarters and gives one
//! [`Step`] for each `quarters_per_detent` quarters in the same direction.
//!
//! A transition where both contacts change is not valid (contact bounce or a
//! missed edge). The decoder ignores it.

/// One detent of the wheel.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Step {
    /// A turn clockwise, as seen from the front of the wheel.
    Clockwise,
    /// A turn anticlockwise, as seen from the front of the wheel.
    Anticlockwise,
}

/// The decoder. Give it each new level of A and B with [`Decoder::update`].
#[derive(Debug, Clone)]
pub struct Decoder {
    state: u8,
    quarters: i8,
    quarters_per_detent: i8,
}

/// The change in quarters for each transition, indexed by
/// `(previous << 2) | next`, where each state is `(A << 1) | B`.
const TABLE: [i8; 16] = [
    0, 1, -1, 0, //  from 00
    -1, 0, 0, 1, //  from 01
    1, 0, 0, -1, //  from 10
    0, -1, 1, 0, //  from 11
];

impl Decoder {
    /// Makes a decoder that starts at the levels `a` and `b`.
    ///
    /// `quarters_per_detent` is the number of valid transitions between two
    /// detents. It is usually 4 (one full cycle) or 2.
    ///
    /// # Panics
    ///
    /// If `quarters_per_detent` is not in `1..=4`.
    #[must_use]
    pub fn new(a: bool, b: bool, quarters_per_detent: i8) -> Self {
        assert!((1..=4).contains(&quarters_per_detent));
        Self {
            state: encode(a, b),
            quarters: 0,
            quarters_per_detent,
        }
    }

    /// Gives the new levels of A and B to the decoder. Returns a step when a
    /// detent is complete.
    pub fn update(&mut self, a: bool, b: bool) -> Option<Step> {
        let next = encode(a, b);
        let delta = TABLE[usize::from((self.state << 2) | next)];
        self.state = next;
        self.quarters += delta;
        if self.quarters >= self.quarters_per_detent {
            self.quarters = 0;
            Some(Step::Clockwise)
        } else if self.quarters <= -self.quarters_per_detent {
            self.quarters = 0;
            Some(Step::Anticlockwise)
        } else {
            None
        }
    }
}

const fn encode(a: bool, b: bool) -> u8 {
    ((a as u8) << 1) | b as u8
}

#[cfg(test)]
mod tests {
    use super::*;

    /// One full cycle in the direction that the table counts as positive.
    const FORWARD: [(bool, bool); 4] = [(false, true), (true, true), (true, false), (false, false)];

    fn run(decoder: &mut Decoder, levels: &[(bool, bool)]) -> [Option<Step>; 4] {
        let mut out = [None; 4];
        for (slot, &(a, b)) in out.iter_mut().zip(levels) {
            *slot = decoder.update(a, b);
        }
        out
    }

    #[test]
    fn one_full_cycle_forward_is_one_clockwise_step() {
        let mut decoder = Decoder::new(false, false, 4);
        let out = run(&mut decoder, &FORWARD);
        assert_eq!(out, [None, None, None, Some(Step::Clockwise)]);
    }

    #[test]
    fn one_full_cycle_backward_is_one_anticlockwise_step() {
        let mut decoder = Decoder::new(false, false, 4);
        let mut backward = FORWARD;
        backward.reverse();
        // Reversed, the cycle starts at 00 and must end at 00.
        let backward = [backward[1], backward[2], backward[3], backward[0]];
        let out = run(&mut decoder, &backward);
        assert_eq!(out, [None, None, None, Some(Step::Anticlockwise)]);
    }

    #[test]
    fn half_cycle_detents_give_two_steps_per_cycle() {
        let mut decoder = Decoder::new(false, false, 2);
        let out = run(&mut decoder, &FORWARD);
        assert_eq!(
            out,
            [None, Some(Step::Clockwise), None, Some(Step::Clockwise)]
        );
    }

    #[test]
    fn bounce_on_one_contact_gives_no_step() {
        let mut decoder = Decoder::new(false, false, 4);
        for _ in 0..10 {
            assert_eq!(decoder.update(false, true), None);
            assert_eq!(decoder.update(false, false), None);
        }
    }

    #[test]
    fn a_change_of_both_contacts_is_ignored() {
        let mut decoder = Decoder::new(false, false, 4);
        assert_eq!(decoder.update(true, true), None);
        // From 11, the rest of a forward cycle is 10, 00, 01, 11.
        let out = run(
            &mut decoder,
            &[(true, false), (false, false), (false, true), (true, true)],
        );
        assert_eq!(out, [None, None, None, Some(Step::Clockwise)]);
    }
}
