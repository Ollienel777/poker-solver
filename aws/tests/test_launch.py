"""The launch script, on an AWS of the test's making: what it prints, checks and launches."""

import argparse
import json
import subprocess
import tempfile
import unittest
from pathlib import Path

import _paths
import launch
from awscli import Aws
from test_cost import C7A_8XLARGE, price_list

ACCOUNT = "196229335312"
BUCKET = f"pk-solver-{ACCOUNT}-us-east-2"
C7A_XLARGE = {
    "InstanceType": "c7a.xlarge",
    "VCpuInfo": {"DefaultVCpus": 4, "DefaultCores": 4},
    "MemoryInfo": {"SizeInMiB": 8192},
    "ProcessorInfo": {"SupportedArchitectures": ["x86_64"]},
}
C7A_16XLARGE = dict(C7A_8XLARGE, InstanceType="c7a.16xlarge",
                    VCpuInfo={"DefaultVCpus": 64, "DefaultCores": 64},
                    MemoryInfo={"SizeInMiB": 131072})


class Completed:
    def __init__(self, returncode=0, stdout="", stderr=""):
        self.returncode = returncode
        self.stdout = stdout
        self.stderr = stderr


class FakeAws:
    """Answers the AWS CLI calls the launch makes, from what the test says exists."""

    def __init__(self):
        self.calls = []
        self.exists = {"bucket", "profile", "role"}
        self.group = "sg-0abc"
        self.objects = {}
        self.instances = []
        self.quota = 32.0
        self.user_data = None

    def __call__(self, argv, **kwargs):
        assert argv[0] == "aws"
        args = argv[1:argv.index("--region")]
        self.calls.append(args)
        answer = self.answer(args)
        if isinstance(answer, Completed):
            return answer
        return Completed(stdout="" if answer is None else json.dumps(answer))

    def answer(self, args):
        service, command = args[0], args[1]
        if (service, command) == ("sts", "get-caller-identity"):
            return {"Account": ACCOUNT}
        if (service, command) == ("ec2", "describe-instance-types"):
            name = args[args.index("--instance-types") + 1]
            return {"InstanceTypes": [{"c7a.8xlarge": C7A_8XLARGE, "c7a.xlarge": C7A_XLARGE,
                                       "c7a.16xlarge": C7A_16XLARGE}[name]]}
        if (service, command) == ("pricing", "get-products"):
            return {"PriceList": price_list(1.64224)}
        if (service, command) == ("ec2", "describe-spot-price-history"):
            return {"SpotPriceHistory": [
                {"AvailabilityZone": "us-east-2a", "SpotPrice": "0.666",
                 "Timestamp": "2026-12-28T05:00:00Z"},
                {"AvailabilityZone": "us-east-2c", "SpotPrice": "0.619",
                 "Timestamp": "2026-12-28T04:00:00Z"},
            ]}
        if (service, command) == ("service-quotas", "get-service-quota"):
            return {"Quota": {"Value": self.quota}}
        if (service, command) == ("s3api", "head-bucket"):
            return None if "bucket" in self.exists else Completed(254, stderr="Not Found")
        if (service, command) == ("iam", "get-role"):
            return {} if "role" in self.exists else Completed(254, stderr="NoSuchEntity")
        if (service, command) == ("iam", "get-instance-profile"):
            return {} if "profile" in self.exists else Completed(254, stderr="NoSuchEntity")
        if (service, command) == ("ec2", "describe-vpcs"):
            return {"Vpcs": [{"VpcId": "vpc-076358701c6e33e8b"}]}
        if (service, command) == ("ec2", "describe-security-groups"):
            return {"SecurityGroups": [{"GroupId": self.group}] if self.group else []}
        if (service, command) == ("s3api", "head-object"):
            key = args[args.index("--key") + 1]
            return {} if key in self.objects else Completed(254, stderr="Not Found")
        if (service, command) == ("s3api", "get-object"):
            key = args[args.index("--key") + 1]
            Path(args[-1]).write_text(json.dumps(self.objects[key]))
            return {}
        if (service, command) == ("s3api", "list-objects-v2"):
            prefix = args[args.index("--prefix") + 1]
            if "--delimiter" in args:
                runs = sorted({k[len(prefix):].split("/")[0] for k in self.objects
                               if k.startswith(prefix)})
                return {"CommonPrefixes": [{"Prefix": f"{prefix}{r}/"} for r in runs]}
            keys = sorted(k for k in self.objects if k.startswith(prefix))
            return {"Contents": [{"Key": k} for k in keys]} if keys else {}
        if (service, command) == ("s3", "cp"):
            source, target = args[2], args[3]
            key = target[len(f"s3://{BUCKET}/"):]
            self.objects[key] = (json.loads(Path(source).read_text())
                                 if source.endswith(".json") else Path(source).stat().st_size)
            return None
        if (service, command) == ("s3", "sync"):
            return None
        if (service, command) == ("ec2", "describe-instances"):
            return {"Reservations": [{"Instances": self.instances}]}
        if (service, command) == ("ec2", "run-instances"):
            path = args[args.index("--user-data") + 1][len("file://"):]
            self.user_data = Path(path).read_text()
            zone = (json.loads(args[args.index("--placement") + 1])["AvailabilityZone"]
                    if "--placement" in args else "us-east-2a")
            return {"Instances": [{"InstanceId": "i-0new", "Placement": {"AvailabilityZone": zone}}]}
        if (service, command) == ("ec2", "terminate-instances"):
            ids = args[args.index("--instance-ids") + 1:]
            return {"TerminatingInstances": [
                {"InstanceId": i, "PreviousState": {"Name": "running"},
                 "CurrentState": {"Name": "shutting-down"}} for i in ids]}
        if (service, command) == ("ec2", "wait"):
            return None
        # Setup's writes.
        if service in ("s3api", "iam", "ec2"):
            return {}
        raise AssertionError(f"unexpected aws {' '.join(args)}")

    def made(self, service, command):
        return [c for c in self.calls if c[:2] == [service, command]]


HEAD = "60a1898aaaabbbbccccddddeeeeffff000011112"
OLD = "0123456789abcdef0123456789abcdef01234567"
# The user data at each commit the fake repository holds: HEAD's is the working tree's, marked
# so that a test can tell it came from git; OLD's is an older one, whose watchdog took fewer
# options.
USER_DATA_AT = {
    HEAD: launch.USER_DATA.read_text() + "# at HEAD\n",
    OLD: launch.USER_DATA.read_text().replace(
        ' --bucket "$BUCKET" --run "$RUN" --work "$WORK" --ready "$FLAGS/watchdog-up"', "")
    + "# at OLD\n",
}


def fake_git(*args):
    if args[0] == "rev-parse":
        return HEAD
    if args[0] == "status":
        return ""
    if args[0] == "archive":
        Path(args[args.index("-o") + 1]).write_bytes(b"tarball")
        return ""
    if args[0] == "show":
        commit, path = args[1].split(":", 1)
        assert path == "aws/instance/user-data.sh", path
        if commit not in USER_DATA_AT:
            raise subprocess.CalledProcessError(128, ["git", *args],
                                                stderr=f"fatal: bad object {commit}")
        return USER_DATA_AT[commit].strip()
    raise AssertionError(args)


class LaunchTest(unittest.TestCase):
    def setUp(self):
        self.aws = FakeAws()
        self.printed = []
        self.answers = []
        folder = tempfile.TemporaryDirectory()
        self.addCleanup(folder.cleanup)
        self.buckets = Path(folder.name) / "buckets"
        self.buckets.mkdir()
        for name in ("flop.pkb", "turn.pkb", "river.pkb"):
            (self.buckets / name).write_bytes(name.encode())

    def launcher(self, memory=4.91):
        return launch.Launcher(
            Aws("skein", "us-east-2", run=self.aws),
            out=self.printed.append,
            ask=lambda prompt: self.answers.pop(0),
            git=fake_git,
            estimate_memory=lambda config, buckets: memory,
        )

    def args(self, command="launch", *extra):
        argv = [command, "--run", "a-seed1", "--config", "a", "--iterations", "1,000,000,000",
                "--instance-type", "c7a.8xlarge", "--buckets", str(self.buckets), *extra]
        args = launch.parser().parse_args(argv)
        args.solver_args = ["--seed", "1", "--strategy-interval", "10000"]
        return args

    def line(self, label):
        return next(line for line in self.printed if line.startswith(label))

    def test_the_estimate_prints_the_cost_and_launches_nothing(self):
        self.launcher().estimate(self.args("estimate"))
        self.assertIn("c7a.8xlarge, 32 vCPUs on 32 cores", self.line("Instance"))
        self.assertIn("spot, one-time", self.line("Instance"))
        self.assertIn("196229335312, us-east-2: billed there", self.line("Account"))
        self.assertIn("the game needs 4.91 GB", self.line("Memory"))
        self.assertIn("32 of the account's 32 spot vCPUs", self.line("Quota"))
        self.assertIn("spot $0.62 an hour now in us-east-2c (us-east-2a $0.67)", self.line("Price"))
        self.assertIn("on demand $1.64, the most spot can charge", self.line("Price"))
        self.assertTrue(self.line("Speed").startswith("Speed        192,000 iterations a second"))
        self.assertTrue(self.line("Expected").startswith("Expected     $1.14"))
        self.assertTrue(self.line("At most").startswith("At most      $5.36: the cap of 3h 15m"))
        self.assertIn("after 15 idle minutes, by the watchdog", self.line("Shutdown"))
        self.assertIn("on completion, by the run", self.line("Shutdown"))
        self.assertEqual(self.aws.made("ec2", "run-instances"), [])
        self.assertEqual(self.aws.made("s3", "cp"), [])

    def test_the_shutdown_line_gives_the_idle_minutes_asked_for(self):
        self.launcher().estimate(self.args("estimate", "--idle-minutes", "5"))
        self.assertIn("after 5 idle minutes, by the watchdog", self.line("Shutdown"))

    def test_a_launch_asks_and_launches_nothing_without_yes(self):
        self.answers = ["no"]
        self.assertIsNone(self.launcher().launch(self.args()))
        self.assertIn("Nothing launched.", self.printed)
        self.assertEqual(self.aws.made("ec2", "run-instances"), [])
        self.assertEqual(self.aws.made("s3", "cp"), [])

    def test_a_launch_uploads_the_run_then_starts_a_spot_instance_that_terminates_itself(self):
        self.answers = ["yes"]
        launched = self.launcher().launch(self.args())
        self.assertEqual(launched["InstanceId"], "i-0new")
        settings = self.aws.objects["runs/a-seed1/run.json"]
        digest = launch.buckets_digest(self.buckets)
        self.assertEqual(settings["config"], "a")
        self.assertEqual(settings["iterations"], 10**9)
        self.assertEqual(settings["solver_args"], ["--seed", "1", "--strategy-interval", "10000"])
        self.assertEqual(settings["buckets"], f"buckets/{digest}")
        self.assertEqual(settings["commit"], "60a1898aaaabbbbccccddddeeeeffff000011112")
        self.assertEqual(settings["memory_gb"], 4.91)
        self.assertIn("runs/a-seed1/source.tar.gz", self.aws.objects)
        self.assertEqual(len(self.aws.made("s3", "sync")), 1, "the bucket files, once")

        run = self.aws.made("ec2", "run-instances")[0]
        option = lambda name: run[run.index(name) + 1]
        self.assertEqual(option("--instance-initiated-shutdown-behavior"), "terminate")
        self.assertEqual(json.loads(option("--instance-market-options")), {
            "MarketType": "spot",
            "SpotOptions": {"SpotInstanceType": "one-time",
                            "InstanceInterruptionBehavior": "terminate"}})
        self.assertEqual(json.loads(option("--metadata-options"))["HttpTokens"], "required")
        self.assertEqual(json.loads(option("--placement")), {"AvailabilityZone": "us-east-2c"})
        self.assertTrue(json.loads(option("--block-device-mappings"))[0]["Ebs"]
                        ["DeleteOnTermination"])
        self.assertEqual(option("--iam-instance-profile"), "Name=pk-solver-instance")
        self.assertEqual(option("--security-group-ids"), "sg-0abc")
        self.assertIn("al2023-ami-kernel-default-x86_64", option("--image-id"))
        tags = json.loads(option("--tag-specifications"))
        self.assertEqual({t["ResourceType"] for t in tags}, {"instance", "volume"})

        user_data = self.aws.user_data
        self.assertNotIn("{{", user_data)
        self.assertIn(f"BUCKET={BUCKET}\n", user_data)
        self.assertIn("RUN=a-seed1\n", user_data)
        # The cap of 3h 15m, first; the watchdog's stop 10 minutes before it.
        # The first command, after the variables and the trap that ends the instance however
        # the script ends, is the cap.
        lines = user_data.splitlines()
        trap = lines.index("trap finish EXIT")
        first = next(line for line in lines[trap + 1:] if line and not line.startswith("#"))
        self.assertTrue(first.startswith("shutdown -h +195 "), first)
        self.assertFalse([line for line in lines[:trap] if line.startswith(("aws ", "python3 ",
                                                                             "shutdown "))])
        self.assertIn("--cap-minutes 195 --stop-minutes 10", user_data)
        self.assertIn("--idle-minutes 15", user_data)
        self.assertNotIn("\r", user_data)
        self.assertIn("Launched     i-0new in us-east-2c", self.printed)

    def test_the_bucket_files_already_in_s3_are_not_uploaded_again(self):
        digest = launch.buckets_digest(self.buckets)
        for name in ("flop.pkb", "turn.pkb", "river.pkb"):
            self.aws.objects[f"buckets/{digest}/{name}"] = 1
        self.answers = ["yes"]
        self.launcher().launch(self.args())
        self.assertEqual(self.aws.made("s3", "sync"), [])

    def test_an_on_demand_launch_has_no_spot_options_and_its_price(self):
        self.answers = ["yes"]
        self.aws.quota = 16.0
        self.launcher().launch(self.args("launch", "--on-demand", "--instance-type",
                                         "c7a.xlarge"))
        run = self.aws.made("ec2", "run-instances")[0]
        self.assertNotIn("--instance-market-options", run)
        self.assertNotIn("--placement", run)
        self.assertIn("on demand $1.64 an hour", self.line("Price"))

    def test_a_game_that_does_not_fit_is_refused(self):
        with self.assertRaisesRegex(launch.LaunchError, "under the 18.96 GB the run needs"):
            self.launcher(memory=17.68).estimate(self.args("estimate", "--instance-type",
                                                           "c7a.xlarge"))

    def test_an_instance_over_the_quota_is_refused(self):
        with self.assertRaisesRegex(launch.LaunchError, "over the spot quota of 32"):
            self.launcher().estimate(self.args("estimate", "--instance-type", "c7a.16xlarge"))

    def test_another_config_needs_a_measured_speed(self):
        args = self.args("estimate")
        args.config = "c"
        with self.assertRaisesRegex(launch.LaunchError, "give --speed"):
            self.launcher().estimate(args)
        args.speed = 50_000.0
        self.launcher().estimate(args)
        self.assertIn("measured, as given", self.line("Speed"))

    def test_without_a_memory_figure_the_launch_says_how_to_get_one(self):
        with self.assertRaisesRegex(launch.LaunchError, "give --memory-gb"):
            self.launcher(memory=None).estimate(self.args("estimate"))

    def test_a_run_that_exists_is_not_launched_again(self):
        self.aws.objects["runs/a-seed1/run.json"] = {}
        with self.assertRaisesRegex(launch.LaunchError, "exists already: relaunch it"):
            self.launcher().launch(self.args())

    def test_a_launch_before_setup_says_to_run_it(self):
        self.aws.exists = set()
        self.aws.group = None
        with self.assertRaisesRegex(launch.LaunchError, "run `python aws/launch.py setup`"):
            self.launcher().launch(self.args())

    def test_the_runs_own_options_are_refused(self):
        for option in ("--resume", "--checkpoint-dir", "--stop-file=x", "--iterations"):
            args = self.args("estimate")
            args.solver_args = [option]
            with self.assertRaises(launch.LaunchError):
                self.launcher().estimate(args)

    def test_a_bad_run_name_is_refused(self):
        for name in ("A-seed1", "a seed", "-a", "a;rm", "a" * 41):
            with self.assertRaises(launch.LaunchError):
                launch.check_run_name(name)

    def test_the_user_data_takes_plain_words_only(self):
        with self.assertRaisesRegex(launch.LaunchError, "not a plain word"):
            launch.render_user_data("RUN={{RUN}}", {"RUN": "a; rm -rf /"})
        with self.assertRaisesRegex(launch.LaunchError, "unfilled"):
            launch.render_user_data("RUN={{RUN}} {{BUCKET}}", {"RUN": "a"})

    def test_the_estimate_reads_estimate_preflop(self):
        text = ("Memory a preflop solve would need, estimated before anything is allocated:\n"
                "...\nA solve would run: the game needs 4.91 GB, under the limit of 1000.00 TB.\n")
        self.assertEqual(launch.parse_estimate_memory(text), 4.91)
        self.assertEqual(launch.parse_estimate_memory("the game needs 512.0 MB, over"), 0.512)

    def relaunch_args(self, *extra):
        args = launch.parser().parse_args(["relaunch", "a-seed1", *extra])
        args.solver_args = []
        return args

    def put_run(self, status=None, **fields):
        self.aws.objects["runs/a-seed1/run.json"] = dict({
            "run": "a-seed1", "commit": HEAD, "config": "a", "iterations": 10**9,
            "solver_args": [], "buckets": "buckets/0123", "instance_type": "c7a.8xlarge",
            "spot": True, "speed": 192000.0, "memory_gb": 4.91,
        }, **fields)
        for i in (580_000_000, 600_000_000):
            self.aws.objects[f"runs/a-seed1/checkpoints/checkpoint-{i:012d}.pkc"] = 1
        if status:
            self.aws.objects["runs/a-seed1/status.json"] = status

    def test_a_relaunch_goes_on_from_the_newest_checkpoint(self):
        self.put_run({"outcome": "interrupted", "iterations": 600_000_000, "instance": "i-0old"})
        self.answers = ["yes"]
        self.launcher(memory=None).relaunch(self.relaunch_args())
        self.assertIn("Last         interrupted at 600000000 iterations on i-0old", self.printed)
        self.assertIn("from 600,000,000", self.line("Run"))
        self.assertTrue(self.line("Time").startswith("Time         400,000,000 iterations"))
        self.assertEqual(len(self.aws.made("ec2", "run-instances")), 1)
        self.assertEqual(self.aws.made("s3", "cp"), [], "nothing uploaded again")

    def test_a_launch_takes_the_user_data_of_its_commit_not_the_working_tree(self):
        self.answers = ["yes"]
        self.launcher().launch(self.args())
        self.assertTrue(self.aws.user_data.endswith("# at HEAD\n"))

    def test_a_relaunch_takes_the_user_data_of_the_runs_commit(self):
        # The user data changed since the run was launched; the instance runs the run's old
        # scripts, so it must get the old user data, whose watchdog options they take.
        self.put_run({"outcome": "capped"}, commit=OLD)
        self.answers = ["yes"]
        self.launcher().relaunch(self.relaunch_args())
        self.assertTrue(self.aws.user_data.endswith("# at OLD\n"))
        self.assertNotIn("--ready", self.aws.user_data)
        self.assertIn(f"Source       commit {OLD[:12]}, as launched, with its user data",
                      self.printed)

    def test_a_relaunch_whose_commit_is_not_here_launches_nothing(self):
        self.put_run({"outcome": "capped"}, commit="f" * 40)
        self.answers = ["yes"]
        with self.assertRaisesRegex(launch.LaunchError, "fetch that commit first"):
            self.launcher().relaunch(self.relaunch_args())
        self.assertEqual(self.aws.made("ec2", "run-instances"), [])

    def test_a_launch_records_whether_its_speed_was_measured_and_where(self):
        self.answers = ["yes"]
        self.launcher().launch(self.args())
        run = self.aws.objects["runs/a-seed1/run.json"]
        self.assertEqual((run["speed"], run["speed_measured"], run["speed_instance_type"]),
                         (192000.0, False, "c7a.8xlarge"))
        self.aws.objects.clear()
        self.answers = ["yes"]
        self.launcher().launch(self.args("launch", "--speed", "250000"))
        run = self.aws.objects["runs/a-seed1/run.json"]
        self.assertEqual((run["speed"], run["speed_measured"]), (250000.0, True))

    def test_a_relaunch_keeps_a_measured_speed_on_the_same_instance_type(self):
        self.put_run({"outcome": "capped"}, speed=250000.0, speed_measured=True,
                     speed_instance_type="c7a.8xlarge")
        self.answers = ["yes"]
        self.launcher().relaunch(self.relaunch_args())
        self.assertTrue(self.line("Speed").startswith(
            "Speed        250,000 iterations a second, measured, as given"))

    def test_a_relaunch_on_another_instance_type_takes_the_assumed_speed(self):
        self.put_run({"outcome": "capped"}, speed=192000.0, speed_measured=True,
                     speed_instance_type="c7a.8xlarge")
        self.answers = ["yes"]
        self.launcher().relaunch(self.relaunch_args("--instance-type", "c7a.xlarge"))
        self.assertTrue(self.line("Speed").startswith("Speed        24,000 iterations a second"))
        self.assertIn("assumed: 6,000 a core", self.line("Speed"))

    def test_a_relaunch_of_an_older_run_counts_its_speed_as_assumed(self):
        # run.json from before `speed_measured`: its speed was an assumption, as put_run's is.
        self.put_run({"outcome": "capped"})
        self.answers = ["yes"]
        self.launcher().relaunch(self.relaunch_args("--instance-type", "c7a.xlarge"))
        self.assertTrue(self.line("Speed").startswith("Speed        24,000 iterations a second"))

    def test_a_relaunch_on_another_type_with_no_assumed_speed_asks_for_one(self):
        self.put_run({"outcome": "capped"}, config="hu", speed=540000.0, speed_measured=True,
                     speed_instance_type="c7a.xlarge")
        with self.assertRaisesRegex(launch.LaunchError, "give --speed"):
            self.launcher().relaunch(self.relaunch_args("--instance-type", "c7a.8xlarge"))
        self.answers = ["yes"]
        self.launcher().relaunch(self.relaunch_args("--instance-type", "c7a.xlarge"))
        self.assertIn("540,000 iterations a second, measured", self.line("Speed"))

    def test_a_done_run_or_one_with_an_instance_is_not_relaunched(self):
        self.put_run({"outcome": "done"})
        with self.assertRaisesRegex(launch.LaunchError, "is done"):
            self.launcher().relaunch(self.relaunch_args())
        self.put_run({"outcome": "capped"})
        self.aws.instances = [{"InstanceId": "i-0running", "State": {"Name": "running"}}]
        with self.assertRaisesRegex(launch.LaunchError, "has an instance already: i-0running"):
            self.launcher().relaunch(self.relaunch_args())

    def test_terminate_ends_the_runs_instances(self):
        self.aws.instances = [{"InstanceId": "i-0a", "State": {"Name": "running"}}]
        self.launcher().terminate(argparse.Namespace(run="a-seed1", wait=True))
        self.assertEqual(self.aws.made("ec2", "terminate-instances")[0][-1], "i-0a")
        self.assertEqual(len(self.aws.made("ec2", "wait")), 1)
        self.assertIn("Terminated   i-0a", self.printed)

    def test_status_lists_instances_and_runs(self):
        self.put_run({"outcome": "capped", "iterations": 600_000_000})
        self.aws.instances = [{
            "InstanceId": "i-0a", "State": {"Name": "running"}, "InstanceType": "c7a.8xlarge",
            "InstanceLifecycle": "spot", "LaunchTime": "2026-12-28T12:00:00Z",
            "Tags": [{"Key": "pk-run", "Value": "a-seed1"}],
        }]
        self.launcher().status(argparse.Namespace(run=None))
        self.assertIn("i-0a running, c7a.8xlarge, spot, run a-seed1", self.line("Instance"))
        self.assertEqual(self.line("Run"), "Run          a-seed1: capped at 600000000; "
                                           "newest checkpoint checkpoint-000600000000.pkc")

    def test_setup_makes_what_is_missing_once_told_yes(self):
        self.aws.exists = set()
        self.aws.group = None
        self.answers = ["no"]
        self.launcher().setup(yes=False)
        self.assertIn("Nothing made.", self.printed)
        self.assertEqual(self.aws.made("s3api", "create-bucket"), [])
        self.answers = ["yes"]
        self.launcher().setup(yes=False)
        self.assertEqual(len(self.aws.made("s3api", "create-bucket")), 1)
        self.assertEqual(len(self.aws.made("s3api", "put-public-access-block")), 1)
        self.assertEqual(len(self.aws.made("iam", "create-role")), 1)
        policy = json.loads(self.aws.made("iam", "put-role-policy")[0][-1])
        resources = {r for s in policy["Statement"] for r in [s["Resource"]]}
        self.assertEqual(resources, {f"arn:aws:s3:::{BUCKET}", f"arn:aws:s3:::{BUCKET}/*"})
        self.assertEqual(len(self.aws.made("iam", "add-role-to-instance-profile")), 1)
        made = self.aws.made("ec2", "create-security-group")[0]
        self.assertEqual(made[made.index("--group-name") + 1], "pk-solver")
        self.assertEqual(self.aws.made("ec2", "authorize-security-group-ingress"), [])

    def test_setup_with_everything_there_makes_nothing(self):
        self.launcher().setup(yes=True)
        self.assertIn("Setup        everything is there already", self.printed)


if __name__ == "__main__":
    unittest.main()
