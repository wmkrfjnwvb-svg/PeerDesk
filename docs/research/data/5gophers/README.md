# 5Gophers 1.0 (first-generation US commercial 5G on smartphones: throughput, latency, mobility)

- **Source**: the dataset for WWW'20 "A First Look at Commercial 5G Performance on Smartphones" (Narayanan et al., DOI 10.1145/3366423.3380169). The same team also made Lumos5G. The product owner downloaded it on 2026-11-29.
- **Official archive link** (linked as "Download (5Gophers-v1.0) Dataset" on https://networking.umn.edu/5gophers; supplied by the project owner, checked 2027-01-02): https://drive.google.com/file/d/1lmyDBMJEK9aCGcbd9CxHyDu4hxvyLyif/view
- **Licence**: CC BY 4.0 (see `LICENSE`). We made no changes: the file is the original directory tarred and compressed, without the `__MACOSX` folder.
  - The data contains no geographic coordinates; `location` is just a label such as A, B or C.
- **Relevant to us** (extract with `tar -xJf 5gophers-v1.0.tar.xz -C <empty directory>`):
  - `All-Carriers/02-Round-Trip-Times`: RTT (ms) for three carriers to servers in different regions.
  - `All-Carriers/03-User-Mobility`:
    - `car-driving-trace-1/2`: per-second throughput for all three carriers at once while driving;
    - `walking-trace`: per-second throughput while walking, with radio type, 5G status and handover type.
  - `mmWave-only/04-Ping-Traces`: 34 mmWave ping traces, usable for latency and jitter.
  - `mmWave-only/03/05/06/07`: line-of-sight, obstruction, orientation and distance tests; worst cases for mmWave.
- **All series (2027-01-02)**: `scripts/5gophers-traces.py ... --all` converts the other 318 time series (120 stationary throughput runs, 24 ping traces, 94 line-of-sight, 2 obstruction, 18 orientation and 60 distance runs). Not converted: `02-Round-Trip-Times` (720 values with no order or run id) and `08`–`10` (web page and download times, not link traces). Throughput is application-level TCP: single-connection runs are limited by TCP, not by the link. The new files are listed in `crates/e2e/traces/NEW-2027-01-02.csv` and are not wired into tests.
- **Limits**: 2019 US first-generation 5G, mainly downlink TCP throughput. This is not the same as today's networks or as China's 5G. Uplink stays synthetic.
- **Purpose**: the 5G category in simulation A3. It complements Lumos5G: Lumos5G has one area, per-second throughput plus signal strength; 5Gophers has three-carrier comparisons, handovers and latency traces. The conversion is done on the sim-a2 branch.
