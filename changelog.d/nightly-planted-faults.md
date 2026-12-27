### Every scheduled check proves it can fail

- **Changed:** each nightly job, and the weekly clean-machine install, first runs its tool on a fault planted for it and stops if the tool does not find it: a mutant that a test catches and one that none does, a crash for the fuzzer, a false proof for Kani, a benchmark time over its ceiling, a release that does not exist. Each then says how much it tested, and testing nothing is red.
- **Fixed:** the nightly benchmark job compiled the benchmark and never ran it. It now runs it, and holds the mean to a ceiling.
