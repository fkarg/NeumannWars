"""Validate disjoint Linux CPU allocations for native and C matches."""

import os
from pathlib import Path


def cpu_lanes(raw, *, allow_smt=False):
    lanes = [[int(cpu) for cpu in lane.split(",")] for lane in raw.split(";")]
    if len(lanes) > 245 or any(len(lane) < 2 for lane in lanes):
        raise RuntimeError("each CPU lane needs active CPUs and one infrastructure CPU")
    allowed = os.sched_getaffinity(0)
    logical = set()
    physical = set()
    for lane in lanes:
        lane_cores = set()
        for cpu in lane:
            if cpu not in allowed:
                raise RuntimeError(f"CPU {cpu} is outside the supervisor's affinity")
            if cpu in logical:
                raise RuntimeError(f"logical CPU {cpu} is already assigned to a lane")
            topology = Path(f"/sys/devices/system/cpu/cpu{cpu}/topology")
            core = tuple((topology / name).read_text().strip() for name in ("physical_package_id", "core_id"))
            if core in lane_cores or (not allow_smt and core in physical):
                raise RuntimeError(f"CPU {cpu} aliases a physical core already assigned to a lane")
            logical.add(cpu)
            lane_cores.add(core)
        physical.update(lane_cores)
    return lanes
