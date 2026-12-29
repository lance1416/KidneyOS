//! The checks that every placement policy must pass.

use super::CoreMapEntry;
use super::placement_algorithms::PlacementAlgorithm;
use core::ops::Range;

const FRAMES: usize = 64;
const STEPS: usize = 20_000;

/// The length of the longest run of free frames.
fn longest_free_run(core_map: &[CoreMapEntry]) -> usize {
    core_map
        .split(|entry| entry.allocated())
        .map(<[_]>::len)
        .max()
        .unwrap_or(0)
}

/// A pseudorandom number generator (xorshift) with a fixed seed.
struct Random(u64);

impl Random {
    fn below(&mut self, end: usize) -> usize {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        usize::try_from(self.0 % end as u64).unwrap()
    }
}

/// Allocates and frees frames in a random order. Checks that `A` returns a
/// range of free frames of the requested length, and that it fails only if
/// there is no such range.
pub fn placement_test<A: PlacementAlgorithm>() {
    let mut policy = A::default();
    let mut core_map = [CoreMapEntry::default(); FRAMES];
    let mut allocations: Vec<Range<usize>> = Vec::new();
    let mut random = Random(0x5EED);

    assert_eq!(policy.place(&core_map, FRAMES), Ok(0..FRAMES));
    assert!(policy.place(&core_map, FRAMES + 1).is_err());

    for step in 0..STEPS {
        if !allocations.is_empty() && random.below(2) == 0 {
            let freed = allocations.swap_remove(random.below(allocations.len()));
            core_map[freed].fill(CoreMapEntry::default());
            continue;
        }
        let requested = 1 + random.below(12);
        let longest = longest_free_run(&core_map);
        let Ok(range) = policy.place(&core_map, requested) else {
            assert!(
                requested > longest,
                "step {step}: no range for {requested} frames, but {longest} adjacent frames \
                 are free"
            );
            continue;
        };
        assert_eq!(
            range.len(),
            requested,
            "step {step}: the length of {range:?}"
        );
        assert!(
            range.end <= FRAMES,
            "step {step}: {range:?} is past the end"
        );
        for frame in range.clone() {
            assert!(
                !core_map[frame].allocated(),
                "step {step}: frame {frame} of {range:?} is in use"
            );
            core_map[frame] = CoreMapEntry::default()
                .with_allocated(true)
                .with_next(frame + 1 != range.end);
        }
        allocations.push(range);
    }
}
