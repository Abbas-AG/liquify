//! The cover puzzle: a cover cut into squares, one taken out, slid back into place.

use rand::Rng;

#[derive(Debug, Clone, PartialEq)]
pub struct Puzzle {
    pub side: usize,
    /// Which square of the cover is at each place; the last one is the gap.
    pub tiles: Vec<usize>,
    pub moves: u32,
}

impl Puzzle {
    pub fn new(side: usize, rng: &mut impl Rng) -> Self {
        let mut p = Self { side, tiles: (0..side * side).collect(), moves: 0 };
        // Slid apart, not dealt: half of all deals can't be put back.
        let mut before = usize::MAX;
        while p.solved() || p.moves < (side * side * side * 4) as u32 {
            let gap = p.gap();
            let near: Vec<usize> = (0..side * side).filter(|&i| i != before && p.beside(i, gap)).collect();
            p.slide(near[rng.random_range(0..near.len())]);
            before = gap;
        }
        p.moves = 0;
        p
    }

    pub fn gap(&self) -> usize {
        self.tiles.iter().position(|&t| t + 1 == self.tiles.len()).unwrap_or(0)
    }

    fn beside(&self, a: usize, b: usize) -> bool {
        let n = self.side;
        (a / n).abs_diff(b / n) + (a % n).abs_diff(b % n) == 1
    }

    pub fn solved(&self) -> bool {
        self.tiles.iter().enumerate().all(|(i, t)| i == *t)
    }

    /// The square at `i` towards the gap, with those between them. False: it can't move.
    pub fn slide(&mut self, i: usize) -> bool {
        let (n, mut gap) = (self.side, self.gap());
        if i >= self.tiles.len() || i == gap || (i / n != gap / n && i % n != gap % n) {
            return false;
        }
        let step: isize = match (i / n == gap / n, i > gap) {
            (true, true) => 1,
            (true, false) => -1,
            (false, true) => n as isize,
            (false, false) => -(n as isize),
        };
        while gap != i {
            let next = (gap as isize + step) as usize;
            self.tiles.swap(gap, next);
            gap = next;
        }
        self.moves += 1;
        true
    }

    /// An arrow key: the square on the gap's other side moves that way.
    pub fn arrow(&mut self, dx: isize, dy: isize) -> bool {
        let (n, gap) = (self.side as isize, self.gap() as isize);
        let (x, y) = (gap % n - dx, gap / n - dy);
        (0..n).contains(&x) && (0..n).contains(&y) && self.slide((y * n + x) as usize)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rand::{SeedableRng, rngs::StdRng};

    /// Whether sliding can put it back (the parity of the squares' order and the gap's row).
    fn can_be_solved(p: &Puzzle) -> bool {
        let last = p.tiles.len() - 1;
        let t: Vec<usize> = p.tiles.iter().copied().filter(|t| *t != last).collect();
        let swaps = (0..t.len()).flat_map(|i| (i + 1..t.len()).map(move |j| (i, j))).filter(|&(i, j)| t[i] > t[j]).count();
        let row = p.side - 1 - p.gap() / p.side;
        if p.side % 2 == 1 { swaps % 2 == 0 } else { (swaps + row) % 2 == 0 }
    }

    #[test]
    fn every_puzzle_can_be_solved() {
        for seed in 0..200 {
            let p = Puzzle::new(3 + (seed % 2) as usize, &mut StdRng::seed_from_u64(seed));
            assert!(!p.solved() && p.moves == 0 && can_be_solved(&p), "seed {seed}");
        }
    }

    #[test]
    fn a_row_slides_together_and_only_towards_the_gap() {
        let mut p = Puzzle { side: 3, tiles: (0..9).collect(), moves: 0 };
        assert!(!p.slide(0) && !p.slide(8) && !p.slide(9));
        assert!(p.slide(6), "both squares left of the gap");
        assert_eq!((&p.tiles[6..], p.moves), (&[8, 6, 7][..], 1));
        assert!(p.arrow(-1, 0) && p.arrow(-1, 0) && !p.arrow(-1, 0));
        assert!(p.solved());
        assert!(p.arrow(0, 1) && !p.solved() && !p.arrow(-1, 0) && p.arrow(1, 0));
    }
}
