"""The cost estimate."""

import json
import unittest

import _paths
import cost

C7A_8XLARGE = {
    "InstanceType": "c7a.8xlarge",
    "VCpuInfo": {"DefaultVCpus": 32, "DefaultCores": 32, "DefaultThreadsPerCore": 1},
    "MemoryInfo": {"SizeInMiB": 65536},
    "ProcessorInfo": {"SupportedArchitectures": ["x86_64"]},
}


def price_list(*prices, operation="RunInstances"):
    """A `PriceList` as `aws pricing get-products` gives it: JSON strings."""
    return [json.dumps({
        "product": {"attributes": {"operation": operation, "usagetype": "USE2-BoxUsage"}},
        "terms": {"OnDemand": {"T1": {"priceDimensions": {"D1": {
            "unit": "Hrs", "pricePerUnit": {"USD": f"{price:.10f}"},
        }}}}},
    }) for price in prices]


class CostTest(unittest.TestCase):
    def test_an_instance_type_from_ec2(self):
        instance = cost.parse_instance_type(C7A_8XLARGE)
        self.assertEqual((instance.vcpus, instance.cores, instance.arch), (32, 32, "x86_64"))
        self.assertAlmostEqual(instance.memory_gb, 68.72, places=2)

    def test_the_on_demand_price_from_the_price_list(self):
        self.assertEqual(cost.parse_on_demand_price(price_list(1.64224)), 1.64224)
        # A product of another operation is not the instance's price.
        both = price_list(1.64224) + price_list(9.99, operation="RunInstances:0002")
        self.assertEqual(cost.parse_on_demand_price(both), 1.64224)
        with self.assertRaises(ValueError):
            cost.parse_on_demand_price(price_list(1.0, 2.0))
        with self.assertRaises(ValueError):
            cost.parse_on_demand_price([])

    def test_the_latest_spot_price_of_each_zone_and_the_cheapest(self):
        history = [
            {"AvailabilityZone": "us-east-2a", "SpotPrice": "0.700", "Timestamp": "2026-12-28T01:00:00Z"},
            {"AvailabilityZone": "us-east-2a", "SpotPrice": "0.666", "Timestamp": "2026-12-28T05:00:00Z"},
            {"AvailabilityZone": "us-east-2c", "SpotPrice": "0.619", "Timestamp": "2026-12-27T16:00:00Z"},
            {"AvailabilityZone": "us-east-2b", "SpotPrice": "0.694", "Timestamp": "2026-12-27T19:00:00Z"},
        ]
        prices = cost.latest_spot_prices(history)
        self.assertEqual(prices, {"us-east-2a": 0.666, "us-east-2b": 0.694, "us-east-2c": 0.619})
        self.assertEqual(cost.cheapest_zone(prices), "us-east-2c")

    def test_the_discounts_left_between_two_iterations(self):
        million = 1_000_000
        self.assertEqual(cost.discounts_between(0, 10**9, million, 40), 40)
        self.assertEqual(cost.discounts_between(20 * million, 10**9, million, 40), 20)
        self.assertEqual(cost.discounts_between(2_500_000, 10**9, million, 40), 38)
        self.assertEqual(cost.discounts_between(50 * million, 10**9, million, 40), 0)
        self.assertEqual(cost.discounts_between(0, 5 * million, million, 40), 5)

    def test_config_a_alone_has_an_assumed_speed(self):
        instance = cost.parse_instance_type(C7A_8XLARGE)
        self.assertEqual(cost.assumed_speed("a", instance), 192_000)
        self.assertEqual(cost.assumed_speed("A", instance), 192_000)
        self.assertIsNone(cost.assumed_speed("c", instance))

    def test_a_billion_iterations_of_config_a_on_a_c7a_8xlarge_spot(self):
        e = cost.estimate(
            iterations=10**9, start=0, speed=192_000, speed_note="assumed",
            discount_every=1_000_000, discount_epochs=40, checkpoint_minutes=20,
            price=0.619, price_note="spot", on_demand=1.64224, disk_gb=30,
        )
        solve = 10**9 / 192_000 / 3600
        self.assertAlmostEqual(e.solve_hours, solve)
        self.assertAlmostEqual(e.discount_hours, 40 * 13.4 / 3600)
        # A checkpoint every 20 minutes of the solve's 1h 27m, and one at the end.
        self.assertAlmostEqual(e.checkpoint_hours, 5 * 45 / 3600)
        self.assertAlmostEqual(e.setup_hours, 10 / 60)
        hours = solve + (40 * 13.4 + 5 * 45) / 3600 + 10 / 60
        self.assertAlmostEqual(e.hours, hours)
        extras = 30 * 0.08 / 730 + 0.005
        self.assertAlmostEqual(e.expected_cost, hours * (0.619 + extras))
        # Half again the expected 1.82 h and half an hour, 3.24 h, up to a quarter: 3.25 h.
        self.assertEqual(e.cap_hours, 3.25)
        self.assertAlmostEqual(e.most_cost, 3.25 * (1.64224 + extras))
        lines = cost.describe(e)
        self.assertTrue(lines[1].startswith("Time         1,000,000,000 iterations: 1h 27m solving"))
        self.assertTrue(lines[3].startswith("Expected     $1.14: 1h 49m at $0.62 an hour"))
        self.assertTrue(lines[4].startswith("At most      $5.36: the cap of 3h 15m"))

    def test_a_resumed_run_costs_only_its_remaining_iterations(self):
        e = cost.estimate(
            iterations=10**9, start=6 * 10**8, speed=192_000, speed_note="",
            discount_every=1_000_000, discount_epochs=40, checkpoint_minutes=20,
            price=0.619, price_note="", on_demand=1.64224, disk_gb=30, cap_hours=2.0,
        )
        self.assertEqual(e.iterations, 4 * 10**8)
        self.assertEqual(e.discount_hours, 0)
        self.assertEqual(e.cap_hours, 2.0)

    def test_a_cap_before_the_end_prices_the_launch_to_the_cap(self):
        e = cost.estimate(
            iterations=10**10, start=0, speed=200_000, speed_note="",
            discount_every=1_000_000, discount_epochs=40, checkpoint_minutes=1,
            price=0.0838, price_note="", on_demand=0.20528, disk_gb=30, cap_hours=0.4,
        )
        self.assertGreater(e.hours, 13)
        self.assertEqual(e.launch_hours, 0.4)
        self.assertAlmostEqual(e.expected_cost, 0.4 * (0.0838 + 30 * 0.08 / 730 + 0.005))
        self.assertIn("the cap comes first, so relaunch the run to go on", cost.describe(e)[3])

    def test_hours_and_minutes(self):
        self.assertEqual(cost.hours_minutes(1.8249), "1h 49m")
        self.assertEqual(cost.hours_minutes(0.25), "0h 15m")
        self.assertEqual(cost.hours_minutes(49.999), "50h 00m")


if __name__ == "__main__":
    unittest.main()
