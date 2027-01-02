"""What a run costs, estimated before it launches.

The time is the setup, the iterations at a speed, the epochs' discounts and the checkpoints.
The speed is the one given with `--speed`, measured; without it, for config A only, #68's
figure of about 6,000 iterations a second a core, from one thread on the dev laptop, times the
instance's physical cores. #68 measured it growing almost linearly through 8 cores and left the
scaling past 16 threads unmeasured, so for a long run #71 times a few million iterations at its
thread count first and passes `--speed`.

The cost is that time at the hourly price, spot in the zone chosen or on demand, plus the root
volume and the public IPv4 address. A spot price can rise as far as the on-demand price, so the
most a run can cost is its cap at the on-demand price.
"""

from __future__ import annotations

import json
import math
from dataclasses import dataclass
from typing import Dict, Iterable, List, Optional

# #68, config A on the dev laptop, 2026-12-25: the iterations a second of one thread on one
# core; a discount, about 13.4 s on one thread whatever the cores; a checkpoint and its
# strategy file, about 45 s.
ASSUMED_SPEED_PER_CORE = {"a": 6000.0}
DISCOUNT_SECONDS = 13.4
CHECKPOINT_SECONDS = 45.0
# The boot, the toolchain, the build and the downloads. Not measured yet: the first live run
# measures it.
SETUP_MINUTES = 10.0
# us-east-2 list prices: gp3 storage a GB-month, and a public IPv4 address an hour.
EBS_GB_MONTH = 0.08
PUBLIC_IPV4_HOUR = 0.005
HOURS_PER_MONTH = 730.0


@dataclass
class InstanceType:
    name: str
    vcpus: int
    cores: int
    memory_mib: int
    arch: str

    @property
    def memory_gb(self) -> float:
        return self.memory_mib * 2**20 / 1e9


def parse_instance_type(described: dict) -> InstanceType:
    """An instance type from one entry of `aws ec2 describe-instance-types`."""
    return InstanceType(
        name=described["InstanceType"],
        vcpus=int(described["VCpuInfo"]["DefaultVCpus"]),
        cores=int(described["VCpuInfo"].get("DefaultCores", described["VCpuInfo"]["DefaultVCpus"])),
        memory_mib=int(described["MemoryInfo"]["SizeInMiB"]),
        arch=described["ProcessorInfo"]["SupportedArchitectures"][0],
    )


def parse_on_demand_price(price_list: Iterable[str]) -> float:
    """The hourly on-demand price from `aws pricing get-products`'s `PriceList`, for a Linux,
    shared-tenancy, no-licence instance."""
    prices = []
    for entry in price_list:
        product = json.loads(entry)
        attributes = product["product"]["attributes"]
        if attributes.get("operation") != "RunInstances":
            continue
        for term in product["terms"].get("OnDemand", {}).values():
            for dimension in term["priceDimensions"].values():
                if dimension.get("unit") == "Hrs":
                    prices.append(float(dimension["pricePerUnit"]["USD"]))
    prices = [price for price in prices if price > 0]
    if len(set(prices)) != 1:
        raise ValueError(f"expected one on-demand price, found {sorted(set(prices))}")
    return prices[0]


def latest_spot_prices(history: Iterable[dict]) -> Dict[str, float]:
    """The latest spot price of each zone, from `aws ec2 describe-spot-price-history`."""
    latest: Dict[str, tuple] = {}
    for entry in history:
        zone = entry["AvailabilityZone"]
        stamp = entry["Timestamp"]
        if zone not in latest or stamp > latest[zone][0]:
            latest[zone] = (stamp, float(entry["SpotPrice"]))
    return {zone: price for zone, (_, price) in sorted(latest.items())}


def cheapest_zone(prices: Dict[str, float]) -> str:
    return min(sorted(prices), key=lambda zone: prices[zone])


def discounts_between(start: int, end: int, every: int, epochs: int) -> int:
    """The epochs' discounts that fall after iteration `start` and up to `end`: at the end of
    each of the first `epochs` epochs of `every` iterations (DECISIONS P104)."""
    last = min(end // every, epochs)
    first = start // every
    return max(0, last - first)


@dataclass
class Estimate:
    iterations: int
    speed: float
    speed_note: str
    setup_hours: float
    solve_hours: float
    discount_hours: float
    checkpoint_hours: float
    cap_hours: float
    price: float
    price_note: str
    on_demand: float
    disk_gb: int

    @property
    def hours(self) -> float:
        return self.setup_hours + self.solve_hours + self.discount_hours + self.checkpoint_hours

    @property
    def extras_per_hour(self) -> float:
        return self.disk_gb * EBS_GB_MONTH / HOURS_PER_MONTH + PUBLIC_IPV4_HOUR

    @property
    def launch_hours(self) -> float:
        """This launch's hours: the run's, or the cap's if the cap comes first."""
        return min(self.hours, self.cap_hours)

    @property
    def expected_cost(self) -> float:
        return self.launch_hours * (self.price + self.extras_per_hour)

    @property
    def most_cost(self) -> float:
        return self.cap_hours * (self.on_demand + self.extras_per_hour)


def default_cap_hours(hours: float) -> float:
    """Half again the expected time and half an hour, rounded up to a quarter hour."""
    return math.ceil((1.5 * hours + 0.5) * 4) / 4


def assumed_speed(config: str, instance: InstanceType) -> Optional[float]:
    per_core = ASSUMED_SPEED_PER_CORE.get(config.lower())
    return None if per_core is None else per_core * instance.cores


def estimate(
    iterations: int,
    start: int,
    speed: float,
    speed_note: str,
    discount_every: int,
    discount_epochs: int,
    checkpoint_minutes: float,
    price: float,
    price_note: str,
    on_demand: float,
    disk_gb: int,
    cap_hours: Optional[float] = None,
    setup_minutes: float = SETUP_MINUTES,
) -> Estimate:
    """The estimate of a solve from iteration `start` to `iterations`."""
    remaining = max(0, iterations - start)
    solve_hours = remaining / speed / 3600
    discounts = discounts_between(start, iterations, discount_every, discount_epochs)
    checkpoints = math.floor(solve_hours * 60 / checkpoint_minutes) + 1
    result = Estimate(
        iterations=remaining,
        speed=speed,
        speed_note=speed_note,
        setup_hours=setup_minutes / 60,
        solve_hours=solve_hours,
        discount_hours=discounts * DISCOUNT_SECONDS / 3600,
        checkpoint_hours=checkpoints * CHECKPOINT_SECONDS / 3600,
        cap_hours=0.0,
        price=price,
        price_note=price_note,
        on_demand=on_demand,
        disk_gb=disk_gb,
    )
    result.cap_hours = cap_hours if cap_hours is not None else default_cap_hours(result.hours)
    return result


def hours_minutes(hours: float) -> str:
    minutes = round(hours * 60)
    return f"{minutes // 60}h {minutes % 60:02d}m"


def dollars(amount: float) -> str:
    return f"${amount:,.2f}"


def describe(estimate: Estimate) -> List[str]:
    """The estimate as `label  text` lines, as the launch prints it."""
    e = estimate
    if e.cap_hours < e.hours:
        expected = (f"Expected     {dollars(e.expected_cost)}: the cap of "
                    f"{hours_minutes(e.cap_hours)} at {dollars(e.price)} an hour, with "
                    f"{dollars(e.extras_per_hour * e.launch_hours)} for the {e.disk_gb} GB disk "
                    f"and the public address; the cap comes first, so relaunch the run to go on")
    else:
        expected = (f"Expected     {dollars(e.expected_cost)}: {hours_minutes(e.hours)} at "
                    f"{dollars(e.price)} an hour, with {dollars(e.extras_per_hour * e.hours)} "
                    f"for the {e.disk_gb} GB disk and the public address")
    return [
        f"Speed        {e.speed:,.0f} iterations a second, {e.speed_note}",
        f"Time         {e.iterations:,} iterations: {hours_minutes(e.solve_hours)} solving, "
        f"{hours_minutes(e.discount_hours)} of discounts, {hours_minutes(e.checkpoint_hours)} of "
        f"checkpoints and {hours_minutes(e.setup_hours)} of setup, "
        f"{hours_minutes(e.hours)} in all",
        f"Price        {e.price_note}",
        expected,
        f"At most      {dollars(e.most_cost)}: the cap of {hours_minutes(e.cap_hours)} at the "
        f"on-demand {dollars(e.on_demand)} an hour",
    ]
