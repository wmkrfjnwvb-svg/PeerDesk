# Lumos5G 1.0 (mmWave 5G downlink throughput, Minneapolis "Loop" area)

- **Source**: the Lumos5G 1.0 dataset that accompanies IMC'20 "Lumos5G: Mapping and Predicting Commercial mmWave 5G Throughput" (Narayanan et al., DOI 10.1145/3419394.3423629), downloaded by the product owner on 2026-11-29.
- **Official archive link** (linked as "Download (lumos5G-v1.0) Dataset" on https://networking.umn.edu/lumos5g; supplied by the project owner, checked 2027-01-02): https://drive.google.com/file/d/1spFuxOe5VFyWOHdeJsBeHPHbHiGidw22/view
- **Licence**: CC BY 4.0 (see `LICENSE`). Attribution is this README plus `LICENSE`; the `THIRD_PARTY_NOTICES.md` entry is added when sim-a2 is merged in (alongside UCC 4G and Starlink).
- **Our modifications**: the location columns `latitude`, `longitude` and `compassDirection` were removed. Every other column and every row (68,118) is unchanged.
- **Contents**: one row per second.
  - `Throughput`: the device's TCP downlink throughput in Mbps, measured with iPerf 3.7.
  - `nrStatus`: `CONNECTED` means the device was on 5G.
  - Also `mobility_mode` (walking / driving), `trajectory_direction`, `movingSpeed` (m/s), signal-strength columns, and an anonymised tower id.
- **All runs (2027-01-02)**: `scripts/lumos5g-traces.py ... --all` also converts the other 110 of the 118 runs at full length (`crates/e2e/traces/lumos5g/lumos5g-<mode>-<direction>-run<NNN>.csv`). The 8 original files are unchanged (the walking ones still stop at 600 s). The new files are not wired into any test or population manifest; they are listed in `crates/e2e/traces/NEW-2027-01-02.csv` for the development/validation split.
- **Limits**: downlink only (no uplink); one area only; mmWave only. The authors note that the signal-strength columns aren't always reliable. Uplink in simulation is still synthetic, and its confidence label stays "low".
- **Purpose**: the 5G category in simulation A3 (replaces synthetic 5G). Conversion script and track members are handled in the sim-a2 branch.
