//! Which values a future keeps while it waits: rustc's `locals_live_across_suspend_points`, for the few locals that a lint asks for.
//!
//! rustc keeps a local over an `.await` when its storage is needed there and it is used later or was borrowed before. The locals here
//! have something to drop, and the drop at the end of their scope is a use, so what is left is whether the storage is needed: from an
//! assignment on, until the scope ends or the value is moved. A move of what was borrowed before ends nothing: something may still
//! point to it. That is why a guard that was used and then given to `drop` is held for clippy.

/// A local that is followed.
pub(super) type Local = usize;
pub(super) type BlockId = usize;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Event {
    /// It gets a value.
    Assign(Local),
    /// All of it is moved.
    Move(Local),
    /// It is borrowed, or a part of it is, or it is dropped in place.
    Borrow(Local),
    /// Its scope ends.
    Dead(Local),
}

#[derive(Default)]
struct Block {
    events: Vec<Event>,
    next: Vec<BlockId>,
    /// The future waits at its end.
    waits: bool,
}

/// The control flow of a body, with what happens to its locals.
#[derive(Default)]
pub(super) struct Flow {
    blocks: Vec<Block>,
}

/// What may be so of a local, on some way to a place.
#[derive(Clone, Copy, Default, PartialEq, Eq)]
struct State {
    needed: bool,
    borrowed: bool,
}

impl Flow {
    pub(super) fn block(&mut self) -> BlockId {
        self.blocks.push(Block::default());
        self.blocks.len() - 1
    }

    pub(super) fn event(&mut self, at: BlockId, event: Event) {
        self.blocks[at].events.push(event);
    }

    pub(super) fn edge(&mut self, from: BlockId, to: BlockId) {
        self.blocks[from].next.push(to);
    }

    pub(super) fn wait(&mut self, at: BlockId) {
        self.blocks[at].waits = true;
    }

    /// Whether each of the first `locals` is held at some wait. The body starts at the first block.
    pub(super) fn held(&self, locals: usize) -> Vec<bool> {
        let mut held = vec![false; locals];
        if locals == 0 || !self.blocks.iter().any(|b| b.waits) {
            return held;
        }
        let mut before: Vec<Option<Vec<State>>> = vec![None; self.blocks.len()];
        before[0] = Some(vec![State::default(); locals]);
        let mut todo = vec![0];
        // A state only grows, so this ends.
        while let Some(at) = todo.pop() {
            let Some(mut state) = before[at].clone() else { continue };
            let block = &self.blocks[at];
            block.events.iter().for_each(|event| apply(&mut state, *event));
            if block.waits {
                held.iter_mut().zip(&state).for_each(|(held, state)| *held |= state.needed);
            }
            for &next in &block.next {
                let known = before[next].get_or_insert_default();
                let joined: Vec<State> =
                    if known.is_empty() { state.clone() } else { known.iter().zip(&state).map(|(a, b)| a.or(*b)).collect() };
                if *known != joined {
                    *known = joined;
                    todo.push(next);
                }
            }
        }
        held
    }
}

impl State {
    fn or(self, other: State) -> State {
        State { needed: self.needed || other.needed, borrowed: self.borrowed || other.borrowed }
    }
}

fn apply(state: &mut [State], event: Event) {
    match event {
        Event::Assign(l) => state[l].needed = true,
        Event::Move(l) => state[l].needed &= state[l].borrowed,
        Event::Borrow(l) => state[l] = State { needed: true, borrowed: true },
        Event::Dead(l) => state[l] = State::default(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use Event::{Assign, Borrow, Dead, Move};

    /// Whether the local is held by a body that does `before` and then waits.
    fn held_after(before: &[Event]) -> bool {
        let mut flow = Flow::default();
        let at = flow.block();
        for event in before {
            flow.event(at, *event);
        }
        flow.wait(at);
        flow.held(1) == [true]
    }

    #[test]
    fn what_was_borrowed_is_held_after_a_move() {
        assert!(held_after(&[Assign(0)]));
        assert!(!held_after(&[]));
        assert!(!held_after(&[Assign(0), Move(0)]));
        assert!(held_after(&[Assign(0), Borrow(0), Move(0)]));
        assert!(!held_after(&[Assign(0), Borrow(0), Move(0), Dead(0)]));
        assert!(!held_after(&[Assign(0), Borrow(0), Dead(0), Assign(0), Move(0)]));
    }

    /// One way to the wait is enough, also when it goes around a loop.
    #[test]
    fn a_value_from_the_last_turn_of_a_loop_is_held() {
        let mut flow = Flow::default();
        let [start, head, after, dead] = [(); 4].map(|()| flow.block());
        flow.edge(start, head);
        flow.wait(head);
        flow.edge(head, after);
        flow.event(after, Assign(0));
        flow.event(after, Borrow(1));
        flow.event(after, Dead(1));
        flow.edge(after, head);
        // Nothing leads here.
        flow.event(dead, Assign(2));
        flow.edge(dead, head);
        assert_eq!(flow.held(3), [true, false, false]);
    }
}
