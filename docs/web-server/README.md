# Web server design records

These files are the design records for `fusenet serve`, a planned server that downloads like SABnzbd, searches usenet indexers like Prowlarr, and speaks both of their APIs. Nothing in them is implemented yet. fusenet today is the `fusenet` command-line downloader and the crates behind it.

The maintainer wrote these records with coding agents. In them, "the operator" means the maintainer, and "the lead" means the agent that coordinated the other agents.

- [`plan.md`](plan.md) is the build plan, version 3.
- [`research/`](research/) holds the evidence the plan cites: a survey of the engine, the SABnzbd and Prowlarr APIs, and the web stack.
- [`reviews/`](reviews/) holds the adversarial reviews of plan v1, the verification of v2, and [`disposition.md`](reviews/disposition.md), which records what each finding changed.
- [`spikes.md`](spikes.md) holds the measured results of engine spikes S1 (suspend) and S7 (outage hold). The spike code was throwaway and was never pushed, so its branch, `spike-engine`, is not in this repository.

The recorded SABnzbd 4.5.4 API responses that the plan uses are in [`fixtures/sabnzbd-api/`](../../fixtures/sabnzbd-api/README.md).
