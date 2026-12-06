# bench

`run.py` is the benchmark suite. It builds fusenet and the test server, runs the criterion benches, times fusenet, and `fusenet serve` through its SABnzbd API, against SABnzbd and NZBGet on four posts served over loopback by `fusenet-testserver`, and measures the web server plan's budgets: the API under Sonarr's polls and searches against fake indexers, the idle server, and the binary's size. It uses the Python standard library only.

```sh
python3 -I bench/run.py suite
```

[`docs/benchmarks.md`](../docs/benchmarks.md) says what the suite needs, what each section runs, how to run part of it or compare two builds, and holds the results. Run it from the repository root. Large files go under `~/fusenet-bench/`, never into the repository.
