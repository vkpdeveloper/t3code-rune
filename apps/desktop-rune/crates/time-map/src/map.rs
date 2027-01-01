//! Where a turn's time went. Pure: the steps and the turn's own times go in, and bars that add up
//! to exactly its length come out. All times are milliseconds.

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Kind {
    Command,
    Think,
    Read,
    Edit,
    Answer,
    Helper,
    Other,
    Wait,
}

impl Kind {
    pub const ALL: [Self; 8] = [
        Self::Command,
        Self::Think,
        Self::Read,
        Self::Edit,
        Self::Answer,
        Self::Helper,
        Self::Other,
        Self::Wait,
    ];

    fn is_words(self) -> bool {
        matches!(self, Self::Think | Self::Answer)
    }

    /// What an instant counts as when several things went on. Nobody works while a question is
    /// open, and the agent's own tools say more than the words around them.
    fn rank(self) -> u8 {
        match self {
            Self::Wait => 4,
            Self::Command | Self::Read | Self::Edit | Self::Other => 3,
            Self::Helper => 2,
            Self::Answer => 1,
            Self::Think => 0,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Step {
    pub kind: Kind,
    pub from: i64,
    /// None when its end never arrived.
    pub to: Option<i64>,
    /// The last sign of it.
    pub seen: i64,
}

/// Part of a bar. Without a step it is the model thinking between two of them.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Piece {
    pub step: Option<usize>,
    pub kind: Kind,
    pub from: i64,
    pub to: i64,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Map {
    pub total: i64,
    /// What each instant counts as, from 0 to `total` without a hole or an overlap.
    pub main: Vec<Piece>,
    /// Work beside it, by lane.
    pub beside: Vec<Vec<Piece>>,
    /// When each step ran, from the start of the turn.
    pub ran: Vec<(i64, i64)>,
}

/// More work side by side than this shares the last lane.
const LANES: usize = 5;

/// The turn's end, from how long it worked: the time it waited for the person comes on top.
pub fn end_after(start: i64, worked: i64, steps: &[Step]) -> i64 {
    let mut waits: Vec<(i64, i64)> = steps
        .iter()
        .filter(|step| step.kind == Kind::Wait)
        .map(|step| (step.from, step.to.unwrap_or(step.seen)))
        .collect();
    waits.sort_unstable();
    let (mut end, mut reached) = (start + worked.max(0), start);
    for (from, to) in waits {
        let from = from.max(reached);
        if from <= end && to > from {
            end += to - from;
            reached = to;
        }
    }
    end
}

/// `spans` are the times the turn was at work: one run, or several when news woke it again.
pub fn map(steps: &[Step], spans: &[(i64, i64)]) -> Map {
    let spans: Vec<_> = spans.iter().copied().filter(|(from, to)| to > from).collect();
    let total: i64 = spans.iter().map(|(from, to)| to - from).sum();
    let Some(&(start, _)) = spans.first() else { return Map::default() };
    let end = spans.iter().map(|span| span.1).max().unwrap_or(start);

    let shift = clock_shift(steps, start, end);
    let place = |at: i64| -> i64 {
        spans.iter().map(|(from, to)| (at + shift).clamp(*from, *to) - from).sum()
    };
    let mut starts: Vec<i64> = steps.iter().map(|step| step.from).collect();
    starts.sort_unstable();
    let ran: Vec<(i64, i64)> = steps
        .iter()
        .map(|step| {
            // Without an end it went on until the agent did something else, or the turn ended.
            let to = step.to.unwrap_or_else(|| {
                let last = step.from.max(step.seen);
                starts.get(starts.partition_point(|at| *at <= last)).copied().unwrap_or(end - shift)
            });
            (place(step.from), place(to.max(step.from)))
        })
        .collect();

    let mut main: Vec<Piece> = Vec::new();
    let mut beside: Vec<Piece> = Vec::new();
    let mut order: Vec<usize> = (0..steps.len()).filter(|at| ran[*at].1 > ran[*at].0).collect();
    order.sort_by_key(|at| (ran[*at].0, *at));
    let mut edges: Vec<i64> = order.iter().flat_map(|at| [ran[*at].0, ran[*at].1]).collect();
    edges.extend([0, total]);
    edges.sort_unstable();
    edges.dedup();
    let mut coming = order.into_iter().peekable();
    let mut active: Vec<usize> = Vec::new();
    let mut before: Option<usize> = None;
    for edge in edges.windows(2) {
        let (from, to) = (edge[0], edge[1]);
        active.retain(|at| ran[*at].1 > from);
        while let Some(at) = coming.next_if(|at| ran[*at].0 <= from) {
            active.push(at);
        }
        let now = counted(steps, &ran, &active, before);
        before = now;
        let kind = now.map_or(Kind::Think, |at| steps[at].kind);
        extend(&mut main, Piece { step: now, kind, from, to });
        for &at in active.iter().filter(|at| Some(**at) != now) {
            let kind = steps[at].kind;
            // A call that needs an approval has begun but does nothing until it gets one.
            let held = now.is_some_and(|now| steps[now].kind == Kind::Wait) && kind != Kind::Helper;
            if !kind.is_words() && !held {
                beside.push(Piece { step: Some(at), kind, from, to });
            }
        }
    }
    Map { total, main, beside: lanes(beside), ran }
}

/// Steps timed by another clock lie outside the turn. When most do, all move by the same amount.
fn clock_shift(steps: &[Step], start: i64, end: i64) -> i64 {
    let outside = steps.iter().filter(|step| !(start..=end).contains(&step.from)).count();
    let first = steps.iter().map(|step| step.from).min();
    match first {
        Some(first) if outside * 2 > steps.len() => start - first,
        _ => 0,
    }
}

/// The step an instant counts for. One under way keeps it, so a bar is not cut without need.
fn counted(
    steps: &[Step],
    ran: &[(i64, i64)],
    active: &[usize],
    before: Option<usize>,
) -> Option<usize> {
    let holds = |at: &usize| steps[*at].kind.rank() >= Kind::Helper.rank();
    let waiting = active.iter().any(|at| steps[*at].kind == Kind::Wait);
    if let Some(before) = before.filter(|at| !waiting && holds(at) && active.contains(at)) {
        return Some(before);
    }
    let order = |at: &&usize| (steps[**at].kind.rank(), ran[**at].1, std::cmp::Reverse(**at));
    active.iter().max_by_key(order).copied()
}

/// Adds a piece, joined to the last when it goes on with it. Silence beside a thought is the same
/// thinking, whose words came late.
fn extend(pieces: &mut Vec<Piece>, piece: Piece) {
    if let Some(last) = pieces.last_mut()
        && last.to == piece.from
        && last.kind == piece.kind
        && (last.step == piece.step
            || (piece.kind == Kind::Think && (last.step.is_none() || piece.step.is_none())))
    {
        last.to = piece.to;
        last.step = last.step.or(piece.step);
        return;
    }
    pieces.push(piece);
}

/// Puts each step in the first free lane, and keeps it there.
fn lanes(pieces: Vec<Piece>) -> Vec<Vec<Piece>> {
    let mut lanes: Vec<Vec<Piece>> = Vec::new();
    for piece in pieces {
        let goes_on = |lane: &Vec<Piece>| {
            lane.last().is_some_and(|last| last.step == piece.step && last.to == piece.from)
        };
        let free = |lane: &Vec<Piece>| lane.last().is_none_or(|last| last.to <= piece.from);
        let lane = lanes.iter().position(goes_on).or_else(|| lanes.iter().position(free));
        match lane {
            Some(lane) => extend(&mut lanes[lane], piece),
            None if lanes.len() < LANES => lanes.push(vec![piece]),
            None => lanes[LANES - 1].push(piece),
        }
    }
    lanes
}

impl Map {
    pub fn sum(&self, kind: Kind) -> i64 {
        self.main.iter().filter(|it| it.kind == kind).map(|it| it.to - it.from).sum()
    }

    /// The kinds that took any time, the longest first.
    pub fn sums(&self) -> Vec<(Kind, i64)> {
        let mut sums: Vec<_> = Kind::ALL.map(|kind| (kind, self.sum(kind))).into();
        sums.retain(|(_, sum)| *sum > 0);
        sums.sort_by_key(|(_, sum)| std::cmp::Reverse(*sum));
        sums
    }

    /// How many other steps ran at some point while this one did.
    pub fn neighbours(&self, step: usize) -> usize {
        let (from, to) = self.ran[step];
        let meets = |piece: &&Piece| piece.from < to && piece.to > from && !piece.kind.is_words();
        let mut others: Vec<usize> = self
            .main
            .iter()
            .chain(self.beside.iter().flatten())
            .filter(meets)
            .filter_map(|piece| piece.step.filter(|other| *other != step))
            .collect();
        others.sort_unstable();
        others.dedup();
        others.len()
    }
}

/// A bar as drawn, in points. It may stand for several pieces too thin to draw.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Bar {
    pub x: f32,
    pub width: f32,
    /// The longest piece in it, which gives it its kind.
    pub piece: Piece,
    pub count: usize,
    pub from: i64,
    pub to: i64,
}

/// The least a bar takes, its gap included.
const THIN: f32 = 3.0;

/// Lays pieces out over `width`, joining neighbours too thin to tell apart. There are never more
/// bars than fit, however many steps a turn has.
pub fn bars(pieces: &[Piece], total: i64, width: f32) -> Vec<Bar> {
    let scale = width / total.max(1) as f32;
    let mut bars: Vec<Bar> = Vec::new();
    for piece in pieces {
        let (x, end) = (piece.from as f32 * scale, piece.to as f32 * scale);
        if let Some(last) = bars.last_mut()
            && last.width < THIN
            && (end - x < THIN || last.count > 1)
            && x - (last.x + last.width) < 1.0
            && end - last.x < THIN * 2.0
        {
            last.width = end - last.x;
            last.to = piece.to;
            last.count += 1;
            if piece.to - piece.from > last.piece.to - last.piece.from {
                last.piece = *piece;
            }
            continue;
        }
        bars.push(Bar {
            x,
            width: end - x,
            piece: *piece,
            count: 1,
            from: piece.from,
            to: piece.to,
        });
    }
    bars
}

/// The bar under the pointer, or the closest one: a bar can be thinner than a hand is steady.
pub fn bar_at(bars: &[Bar], x: f32) -> Option<&Bar> {
    let away = |bar: &Bar| (bar.x - x).max(x - bar.x - bar.width).max(0.0);
    let closest = bars.iter().min_by(|a, b| away(a).total_cmp(&away(b)))?;
    (away(closest) <= 4.0).then_some(closest)
}

/// Round times for the axis, without the start and the end.
pub fn ticks(total: i64) -> Vec<i64> {
    const STEPS: [i64; 15] =
        [1, 2, 5, 10, 15, 30, 60, 120, 300, 600, 900, 1_800, 3_600, 7_200, 14_400];
    let step = STEPS.iter().map(|step| step * 1_000).find(|step| total / step <= 6);
    let step = step.unwrap_or(total / 6).max(1);
    // One close to the end would run into its label.
    (1..).map(|at| at * step).take_while(|at| *at < total - total / 8).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn step(kind: Kind, from: i64, to: i64) -> Step {
        Step { kind, from, to: Some(to), seen: to }
    }

    fn hangs(kind: Kind, from: i64, seen: i64) -> Step {
        Step { kind, from, to: None, seen }
    }

    /// Maps the steps, checking what must hold for every turn.
    fn of(steps: &[Step], spans: &[(i64, i64)]) -> Map {
        let map = map(steps, spans);
        assert_eq!(map.total, spans.iter().map(|(from, to)| to - from).sum::<i64>());
        let mut reached = 0;
        for piece in &map.main {
            assert_eq!(piece.from, reached, "a hole or an overlap in {:?}", map.main);
            assert!(piece.to > piece.from);
            reached = piece.to;
        }
        assert_eq!(reached, map.total);
        assert_eq!(map.sums().iter().map(|(_, sum)| sum).sum::<i64>(), map.total);
        for piece in map.beside.iter().flatten() {
            assert!(piece.from >= 0 && piece.to <= map.total && piece.to > piece.from);
        }
        map
    }

    fn main_of(map: &Map) -> Vec<(Option<usize>, i64, i64)> {
        map.main.iter().map(|piece| (piece.step, piece.from, piece.to)).collect()
    }

    #[test]
    fn silence_between_steps_is_the_model_thinking() {
        let map = of(&[step(Kind::Read, 110, 120), step(Kind::Command, 150, 190)], &[(100, 200)]);
        assert_eq!(
            main_of(&map),
            [(None, 0, 10), (Some(0), 10, 20), (None, 20, 50), (Some(1), 50, 90), (None, 90, 100)]
        );
        assert_eq!(map.sums(), [(Kind::Think, 50), (Kind::Command, 40), (Kind::Read, 10)]);
        // A thought and the silence around it are one bar, which leads to the thought.
        let map = of(&[step(Kind::Think, 20, 30), step(Kind::Edit, 60, 80)], &[(0, 80)]);
        assert_eq!(main_of(&map), [(Some(0), 0, 60), (Some(1), 60, 80)]);
    }

    #[test]
    fn a_turn_without_steps_or_time_is_still_whole() {
        assert_eq!(main_of(&of(&[], &[(0, 50)])), [(None, 0, 50)]);
        assert_eq!(map(&[step(Kind::Read, 0, 5)], &[(9, 9)]), Map::default());
        assert_eq!(map(&[], &[]), Map::default());
    }

    #[test]
    fn work_side_by_side_counts_once_and_stacks() {
        let steps = [
            step(Kind::Read, 0, 40),
            step(Kind::Read, 0, 30),
            step(Kind::Command, 10, 100),
            step(Kind::Think, 20, 25),
        ];
        let map = of(&steps, &[(0, 100)]);
        assert_eq!(main_of(&map), [(Some(0), 0, 40), (Some(2), 40, 100)]);
        let lane = |at: usize| -> Vec<_> {
            map.beside[at].iter().map(|piece| (piece.step, piece.from, piece.to)).collect()
        };
        assert_eq!(map.beside.len(), 2);
        assert_eq!(lane(0), [(Some(1), 0, 30)]);
        // The command's start, before it is the only one left.
        assert_eq!(lane(1), [(Some(2), 10, 40)]);
        assert_eq!((map.neighbours(0), map.neighbours(1)), (2, 2));
        assert_eq!(map.ran[2], (10, 100));
    }

    #[test]
    fn helpers_run_beside_each_other_and_share_the_last_lane() {
        let helpers: Vec<Step> = (0..9).map(|at| step(Kind::Helper, at, 100 + at)).collect();
        let map = of(&helpers, &[(0, 120)]);
        assert_eq!(map.beside.len(), LANES);
        assert_eq!(map.sum(Kind::Helper), 108);
        // The agent's own command while helpers work shows, and does not cut their bar.
        let map = of(&[step(Kind::Helper, 0, 90), step(Kind::Command, 20, 30)], &[(0, 100)]);
        assert_eq!(map.sum(Kind::Helper), 90);
        assert_eq!(map.beside, [[Piece { step: Some(1), kind: Kind::Command, from: 20, to: 30 }]]);
    }

    #[test]
    fn a_step_without_an_end_lasts_until_the_next_or_the_turns_end() {
        let steps =
            [hangs(Kind::Command, 10, 10), step(Kind::Edit, 40, 50), hangs(Kind::Command, 70, 75)];
        let map = of(&steps, &[(0, 100)]);
        assert_eq!(map.ran, [(10, 40), (40, 50), (70, 100)]);
        // One that began beside it is not what came next.
        let steps = [hangs(Kind::Command, 10, 30), step(Kind::Read, 12, 20)];
        assert_eq!(of(&steps, &[(0, 100)]).ran[0], (10, 100));
    }

    #[test]
    fn a_steer_that_cuts_off_a_command_leaves_one_whole_turn() {
        // The command never heard that it was replaced, and the new attempt goes on from there.
        let steps = [
            step(Kind::Think, 0, 10),
            hangs(Kind::Command, 10, 12),
            step(Kind::Read, 45, 50),
            step(Kind::Answer, 60, 70),
        ];
        let map = of(&steps, &[(0, 70)]);
        assert_eq!(
            main_of(&map),
            [
                (Some(0), 0, 10),
                (Some(1), 10, 45),
                (Some(2), 45, 50),
                (None, 50, 60),
                (Some(3), 60, 70)
            ]
        );
        assert!(map.beside.is_empty());
    }

    #[test]
    fn a_stopped_turn_ends_where_it_was_stopped() {
        let steps =
            [step(Kind::Read, 0, 10), step(Kind::Command, 20, 500), hangs(Kind::Edit, 30, 30)];
        let map = of(&steps, &[(0, 60)]);
        assert_eq!(map.ran, [(0, 10), (20, 60), (30, 60)]);
        assert_eq!(map.sum(Kind::Command), 40);
    }

    #[test]
    fn waiting_for_an_approval_is_the_persons_time() {
        // The command is there before it may run.
        let steps = [step(Kind::Command, 10, 80), step(Kind::Wait, 12, 60)];
        let map = of(&steps, &[(0, 100)]);
        assert_eq!(map.sum(Kind::Wait), 48);
        assert_eq!(map.sum(Kind::Command), 22);
        assert!(map.beside.is_empty());
        // Helpers do go on.
        let steps = [step(Kind::Helper, 0, 100), step(Kind::Wait, 20, 40)];
        let map = of(&steps, &[(0, 100)]);
        assert_eq!((map.sum(Kind::Helper), map.sum(Kind::Wait)), (80, 20));
        assert_eq!(map.beside.len(), 1);
    }

    #[test]
    fn the_wait_comes_on_top_of_the_time_worked() {
        let steps =
            [step(Kind::Wait, 20, 50), step(Kind::Wait, 30, 60), step(Kind::Wait, 500, 900)];
        assert_eq!(end_after(0, 100, &steps), 140);
        assert_eq!(of(&steps, &[(0, 140)]).sum(Kind::Wait), 40);
        assert_eq!(end_after(10, 100, &[]), 110);
    }

    #[test]
    fn steps_of_another_clock_move_into_the_turn_together() {
        let steps = [step(Kind::Read, 90_010, 90_020), step(Kind::Command, 90_030, 90_070)];
        let map = of(&steps, &[(0, 100)]);
        assert_eq!(map.ran, [(0, 10), (20, 60)]);
        // One late step says nothing about clocks, and ends before it starts at worst.
        let steps =
            [step(Kind::Read, 5, 9), step(Kind::Edit, 20, 12), step(Kind::Command, 300, 400)];
        assert_eq!(of(&steps, &[(0, 100)]).ran, [(5, 9), (20, 20), (100, 100)]);
    }

    #[test]
    fn time_between_runs_that_news_woke_is_left_out() {
        let steps = [step(Kind::Helper, 10, 1_020), step(Kind::Read, 1_030, 1_040)];
        let map = of(&steps, &[(0, 50), (1_000, 1_050)]);
        assert_eq!(map.ran, [(10, 70), (80, 90)]);
    }

    #[test]
    fn hundreds_of_steps_never_need_more_bars_than_fit() {
        let steps: Vec<Step> = (0..3_000)
            .map(|at| {
                let kind = if at % 3 == 0 { Kind::Command } else { Kind::Read };
                step(kind, at * 100, at * 100 + 60)
            })
            .collect();
        let map = of(&steps, &[(0, 300_000)]);
        let bars = bars(&map.main, map.total, 600.0);
        assert!(bars.len() <= 201, "{} bars", bars.len());
        assert_eq!(bars.iter().map(|bar| bar.count).sum::<usize>(), map.main.len());
        for pair in bars.windows(2) {
            assert!((pair[0].x + pair[0].width - pair[1].x).abs() < 0.1);
        }
        assert!(bars.iter().all(|bar| bar.width < THIN * 2.0));
    }

    #[test]
    fn a_long_step_stays_its_own_bar_beside_thin_ones() {
        let steps = [
            step(Kind::Read, 0, 1),
            step(Kind::Edit, 1, 2),
            step(Kind::Command, 2, 900),
            step(Kind::Read, 900, 901),
        ];
        let map = of(&steps, &[(0, 1_000)]);
        let bars = bars(&map.main, map.total, 500.0);
        let kinds: Vec<_> = bars.iter().map(|bar| (bar.piece.kind, bar.count)).collect();
        assert_eq!(kinds, [(Kind::Read, 2), (Kind::Command, 1), (Kind::Read, 1), (Kind::Think, 1)]);
        assert_eq!(bar_at(&bars, 200.0).unwrap().piece.step, Some(2));
        assert_eq!(bar_at(&bars, 900.0), None);
    }

    #[test]
    fn the_axis_has_a_few_round_times_clear_of_its_end() {
        assert_eq!(ticks(660_000), [120_000, 240_000, 360_000, 480_000]);
        assert_eq!(ticks(4_000), [1_000, 2_000, 3_000]);
        assert!(ticks(40 * 3_600_000).len() <= 10);
        assert!(ticks(0).is_empty());
    }
}
