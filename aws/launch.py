"""Launches a preflop solve on an EC2 instance, prints what it will cost first, and looks after
the runs it launched.

    python aws/launch.py setup
    python aws/launch.py estimate --run a-seed1 --config a --iterations 1,000,000,000 \\
        --instance-type c7a.8xlarge
    python aws/launch.py launch --run a-seed1 --config a --iterations 1,000,000,000 \\
        --instance-type c7a.8xlarge --buckets ../poker-solver-gate-hu/buckets \\
        -- --seed 1 --strategy-interval 10000
    python aws/launch.py relaunch a-seed1
    python aws/launch.py status [RUN]
    python aws/launch.py terminate RUN

`setup` makes, once, what every run uses: the S3 bucket, the instance's role and profile, which
may only read and write that bucket, and a security group that lets nothing in. `launch`
uploads the repository at HEAD, the bucket files and the run's settings to
`s3://BUCKET/runs/RUN/`, prints the instance, its memory against the game's, the price, the
time and the cost, and launches only once it is told `yes`. The instance builds the solver,
solves, syncs its checkpoints to S3 and terminates itself (see `aws/README.md`). `relaunch`
launches a run again, to go on from its newest checkpoint in S3 after an interruption or the
cap. Options after `--` go to `solver solve-preflop` as they are.
"""

from __future__ import annotations

import argparse
import hashlib
import json
import math
import re
import subprocess
import sys
import tempfile
from datetime import datetime, timezone
from pathlib import Path
from typing import Callable, Dict, List, Optional, Tuple

import cost
from awscli import Aws, AwsError

REPO = Path(__file__).resolve().parent.parent
USER_DATA = Path(__file__).resolve().parent / "instance" / "user-data.sh"
# The user data's path in the repository: a launch reads it from the run's commit, so that it
# always matches the scripts in the run's `source.tar.gz`, which the instance runs.
USER_DATA_PATH = "aws/instance/user-data.sh"
PROFILE = "skein"
REGION = "us-east-2"
PROJECT = "poker-solver"
ROLE = "pk-solver-instance"
INSTANCE_PROFILE = "pk-solver-instance"
SECURITY_GROUP = "pk-solver"
DISK_GB = 30
IDLE_MINUTES = 15
STOP_MINUTES = 10
WORK = "/opt/pk"
FLAGS = "/run/pk"
AMI = "resolve:ssm:/aws/service/ami-amazon-linux-latest/al2023-ami-kernel-default-{arch}"
# Service Quotas codes: the vCPUs of running instances of the standard families.
SPOT_QUOTA = "L-34B43A08"
ON_DEMAND_QUOTA = "L-1216C47A"
STANDARD_FAMILIES = "acdhimrtz"
# The memory the instance keeps for itself and the page cache, beyond the game's.
OS_MEMORY_GB = 1.0
# The bucket files' mapped pages, which #68 measured beside the estimate: 277 MB.
BUCKET_FILES_GB = 0.28
# The options the runner sets itself (`aws/instance/runner.py`).
RUNNER_OPTIONS = (
    "--config",
    "--iterations",
    "--buckets",
    "--checkpoint-dir",
    "--stop-file",
    "--resume",
    "--no-checkpoints",
)
RUN_NAME = re.compile(r"^[a-z0-9][a-z0-9-]{0,39}$")
ACTIVE_STATES = "pending,running,shutting-down,stopping,stopped"


class LaunchError(RuntimeError):
    pass


def parse_count(text: str) -> int:
    count = int(text.replace(",", "").replace("_", ""))
    if count < 1:
        raise argparse.ArgumentTypeError("give a whole number of at least 1")
    return count


def bucket_name(account: str, region: str) -> str:
    return f"pk-solver-{account}-{region}"


def check_run_name(name: str) -> None:
    if not RUN_NAME.match(name):
        raise LaunchError(
            f"a run's name is up to 40 lowercase letters, digits and dashes, such as a-seed1: "
            f"not {name!r}"
        )


def check_solver_args(args: List[str]) -> None:
    for arg in args:
        if arg.split("=")[0] in RUNNER_OPTIONS:
            raise LaunchError(f"{arg.split('=')[0]} is set by the run itself; leave it out")


def solver_option(args: List[str], name: str, default: str) -> str:
    """The value of `--name V` or `--name=V` in the solver's options, or `default`."""
    for i, arg in enumerate(args):
        if arg == name and i + 1 < len(args):
            return args[i + 1]
        if arg.startswith(name + "="):
            return arg.split("=", 1)[1]
    return default


def render_user_data(template: str, values: Dict[str, str]) -> str:
    """The user data with each `{{KEY}}` replaced; every value is a plain word, so nothing in
    it is read by the shell as more than text."""
    text = template.replace("\r\n", "\n")
    for key, value in values.items():
        if not re.match(r"^[A-Za-z0-9._/:-]+$", value):
            raise LaunchError(f"user data value {key}={value!r} is not a plain word")
        text = text.replace("{{" + key + "}}", value)
    left = re.findall(r"\{\{[A-Z_]+\}\}", text)
    if left:
        raise LaunchError(f"user data placeholders left unfilled: {sorted(set(left))}")
    if len(text.encode()) > 16 * 1024:
        raise LaunchError("the user data is over EC2's 16 KB")
    return text


def relaunch_speed(settings: dict, instance_name: str, given: Optional[float]) -> Optional[float]:
    """The speed a relaunch plans with: the one given; else the run's, if it was measured on the
    same instance type; else None, so that the plan takes the config's assumed speed per core,
    or asks for `--speed`. A run.json from before `speed_measured` counts as assumed."""
    if given is not None:
        return given
    if settings.get("speed_measured") and settings.get("speed_instance_type") == instance_name:
        return settings.get("speed")
    return None


def tags(run: str) -> List[dict]:
    return [
        {"Key": "Name", "Value": f"pk-run-{run}"},
        {"Key": "pk-run", "Value": run},
        {"Key": "pk-project", "Value": PROJECT},
    ]


def run_instances_args(
    run: str,
    instance: cost.InstanceType,
    zone: Optional[str],
    spot: bool,
    security_group: str,
    user_data_path: Path,
) -> List[str]:
    """The arguments of `aws ec2 run-instances` for a run's instance."""
    args = [
        "ec2", "run-instances",
        "--image-id", AMI.format(arch=instance.arch),
        "--instance-type", instance.name,
        "--count", "1",
        "--iam-instance-profile", f"Name={INSTANCE_PROFILE}",
        "--security-group-ids", security_group,
        # Every shutdown from inside, the run's own included, terminates the instance.
        "--instance-initiated-shutdown-behavior", "terminate",
        "--metadata-options", json.dumps(
            {"HttpTokens": "required", "HttpEndpoint": "enabled", "HttpPutResponseHopLimit": 1}
        ),
        "--block-device-mappings", json.dumps([{
            "DeviceName": "/dev/xvda",
            "Ebs": {"VolumeSize": DISK_GB, "VolumeType": "gp3", "DeleteOnTermination": True,
                    "Encrypted": True},
        }]),
        "--user-data", "file://" + user_data_path.as_posix(),
        "--tag-specifications", json.dumps([
            {"ResourceType": "instance", "Tags": tags(run)},
            {"ResourceType": "volume", "Tags": tags(run)},
        ]),
    ]
    if zone:
        args += ["--placement", json.dumps({"AvailabilityZone": zone})]
    if spot:
        args += ["--instance-market-options", json.dumps({
            "MarketType": "spot",
            "SpotOptions": {"SpotInstanceType": "one-time",
                            "InstanceInterruptionBehavior": "terminate"},
        })]
    return args


def parse_estimate_memory(text: str) -> float:
    """The gigabytes of `solver estimate-preflop`'s `the game needs 4.91 GB`."""
    match = re.search(r"the game needs ([\d.]+) (B|kB|MB|GB)", text)
    if not match:
        raise LaunchError("estimate-preflop printed no memory figure")
    scale = {"B": 1e-9, "kB": 1e-6, "MB": 1e-3, "GB": 1.0}[match.group(2)]
    return float(match.group(1)) * scale


def buckets_digest(folder: Path) -> str:
    """A name for the bucket files: the first 16 hex digits of a SHA-256 over their names and
    bytes, so that each set is uploaded once and a run names the set it played on."""
    digest = hashlib.sha256()
    for name in ("flop.pkb", "turn.pkb", "river.pkb"):
        path = folder / name
        if not path.is_file():
            raise LaunchError(f"{folder} has no {name}; build it with `solver build-buckets`")
        digest.update(name.encode() + b"\0")
        with open(path, "rb") as file:
            for block in iter(lambda: file.read(1 << 20), b""):
                digest.update(block)
    return digest.hexdigest()[:16]


def git(*args: str) -> str:
    return subprocess.run(
        ["git", "-C", str(REPO), *args], capture_output=True, text=True, check=True
    ).stdout.strip()


def now_iso() -> str:
    return datetime.now(timezone.utc).replace(microsecond=0).isoformat().replace("+00:00", "Z")


class Launcher:
    def __init__(
        self,
        aws: Aws,
        out: Callable[[str], None] = print,
        ask: Callable[[str], str] = input,
        git: Callable[..., str] = git,
        estimate_memory: Optional[Callable[[str, Optional[Path]], Optional[float]]] = None,
    ):
        self.aws = aws
        self.out = out
        self.ask = ask
        self.git = git
        self.estimate_memory = estimate_memory or self._estimate_memory

    # What the account holds.

    def account(self) -> str:
        return self.aws("sts", "get-caller-identity")["Account"]

    def instance_type(self, name: str) -> cost.InstanceType:
        answer = self.aws("ec2", "describe-instance-types", "--instance-types", name)
        return cost.parse_instance_type(answer["InstanceTypes"][0])

    def on_demand_price(self, name: str) -> float:
        filters = [
            ("instanceType", name),
            ("regionCode", self.aws.region),
            ("operatingSystem", "Linux"),
            ("tenancy", "Shared"),
            ("preInstalledSw", "NA"),
            ("capacitystatus", "Used"),
            ("licenseModel", "No License required"),
        ]
        args = ["pricing", "get-products", "--service-code", "AmazonEC2", "--filters"]
        args += [f"Type=TERM_MATCH,Field={field},Value={value}" for field, value in filters]
        # The price list is served from us-east-1 whatever the instance's region.
        answer = self.aws(*args, region="us-east-1")
        return cost.parse_on_demand_price(answer["PriceList"])

    def spot_prices(self, name: str) -> Dict[str, float]:
        answer = self.aws(
            "ec2", "describe-spot-price-history",
            "--instance-types", name,
            "--product-descriptions", "Linux/UNIX",
            "--start-time", now_iso(),
        )
        return cost.latest_spot_prices(answer["SpotPriceHistory"])

    def quota(self, instance: cost.InstanceType, spot: bool) -> Optional[float]:
        if instance.name[0] not in STANDARD_FAMILIES:
            return None
        code = SPOT_QUOTA if spot else ON_DEMAND_QUOTA
        answer = self.aws("service-quotas", "get-service-quota", "--service-code", "ec2",
                          "--quota-code", code)
        return float(answer["Quota"]["Value"])

    def object_names(self, bucket: str, prefix: str) -> List[str]:
        answer = self.aws("s3api", "list-objects-v2", "--bucket", bucket, "--prefix", prefix)
        contents = (answer or {}).get("Contents") or []
        return [entry["Key"][len(prefix):] for entry in contents]

    def run_names(self, bucket: str) -> List[str]:
        answer = self.aws("s3api", "list-objects-v2", "--bucket", bucket, "--prefix", "runs/",
                          "--delimiter", "/")
        prefixes = (answer or {}).get("CommonPrefixes") or []
        return sorted(entry["Prefix"][len("runs/"):].rstrip("/") for entry in prefixes)

    def read_json(self, bucket: str, key: str) -> Optional[dict]:
        if not self.aws.ok("s3api", "head-object", "--bucket", bucket, "--key", key):
            return None
        with tempfile.TemporaryDirectory() as folder:
            path = Path(folder) / "object.json"
            self.aws("s3api", "get-object", "--bucket", bucket, "--key", key, str(path))
            return json.loads(path.read_text())

    def instances(self, run: Optional[str] = None) -> List[dict]:
        """The project's instances that are not terminated, or one run's."""
        filters = [f"Name=tag:pk-project,Values={PROJECT}",
                   f"Name=instance-state-name,Values={ACTIVE_STATES}"]
        if run:
            filters.append(f"Name=tag:pk-run,Values={run}")
        answer = self.aws("ec2", "describe-instances", "--filters", *filters)
        return [i for r in answer["Reservations"] for i in r["Instances"]]

    def default_vpc(self) -> Optional[str]:
        answer = self.aws("ec2", "describe-vpcs", "--filters", "Name=is-default,Values=true")
        vpcs = answer["Vpcs"]
        return vpcs[0]["VpcId"] if vpcs else None

    def security_group(self, vpc: str) -> Optional[str]:
        answer = self.aws(
            "ec2", "describe-security-groups",
            "--filters", f"Name=group-name,Values={SECURITY_GROUP}", f"Name=vpc-id,Values={vpc}",
        )
        groups = answer["SecurityGroups"]
        return groups[0]["GroupId"] if groups else None

    def _estimate_memory(self, config: str, buckets: Optional[Path]) -> Optional[float]:
        """The game's memory by `solver estimate-preflop`, if the release binary is built."""
        for name in ("solver", "solver.exe"):
            binary = REPO / "target" / "release" / name
            if binary.is_file():
                args = [str(binary), "estimate-preflop", "--config", config, "--max-memory", "1e6"]
                if buckets:
                    args += ["--buckets", str(buckets)]
                result = subprocess.run(args, cwd=REPO, capture_output=True, text=True)
                if result.returncode != 0:
                    raise LaunchError(f"estimate-preflop failed: {result.stderr.strip()}")
                return parse_estimate_memory(result.stdout)
        return None

    # Setup.

    def setup(self, yes: bool) -> None:
        account = self.account()
        bucket = bucket_name(account, self.aws.region)
        vpc = self.default_vpc()
        if vpc is None:
            raise LaunchError(f"{self.aws.region} has no default VPC to launch in")
        todo = []
        if not self.aws.ok("s3api", "head-bucket", "--bucket", bucket):
            todo.append(("the bucket " + bucket, lambda: self.make_bucket(bucket)))
        if not self.aws.ok("iam", "get-role", "--role-name", ROLE):
            todo.append((f"the role {ROLE}, which may read and write only {bucket}",
                         lambda: self.make_role(bucket)))
        if not self.aws.ok("iam", "get-instance-profile", "--instance-profile-name",
                           INSTANCE_PROFILE):
            todo.append((f"the instance profile {INSTANCE_PROFILE}", self.make_instance_profile))
        if self.security_group(vpc) is None:
            todo.append((f"the security group {SECURITY_GROUP} in {vpc}, which lets nothing in",
                         lambda: self.make_security_group(vpc)))
        self.out(f"Account      {account}, {self.aws.region}")
        if not todo:
            self.out("Setup        everything is there already")
            return
        for what, _ in todo:
            self.out(f"To make      {what}")
        if not yes and self.ask("Make them? Type yes to make them: ").strip() != "yes":
            self.out("Nothing made.")
            return
        for what, make in todo:
            make()
            self.out(f"Made         {what}")

    def make_bucket(self, bucket: str) -> None:
        region = self.aws.region
        args = ["s3api", "create-bucket", "--bucket", bucket]
        if region != "us-east-1":
            args += ["--create-bucket-configuration", f"LocationConstraint={region}"]
        self.aws(*args)
        self.aws("s3api", "put-public-access-block", "--bucket", bucket,
                 "--public-access-block-configuration",
                 "BlockPublicAcls=true,IgnorePublicAcls=true,BlockPublicPolicy=true,"
                 "RestrictPublicBuckets=true")
        self.aws("s3api", "put-bucket-versioning", "--bucket", bucket,
                 "--versioning-configuration", "Status=Enabled")
        # Old versions go after 30 days, and the parts of an upload cut off after 7.
        self.aws("s3api", "put-bucket-lifecycle-configuration", "--bucket", bucket,
                 "--lifecycle-configuration", json.dumps({"Rules": [{
                     "ID": "pk-tidy", "Status": "Enabled", "Filter": {},
                     "NoncurrentVersionExpiration": {"NoncurrentDays": 30},
                     "AbortIncompleteMultipartUpload": {"DaysAfterInitiation": 7},
                 }]}))
        self.aws("s3api", "put-bucket-tagging", "--bucket", bucket, "--tagging",
                 json.dumps({"TagSet": [{"Key": "pk-project", "Value": PROJECT}]}))

    def make_role(self, bucket: str) -> None:
        trust = {"Version": "2012-10-17", "Statement": [{
            "Effect": "Allow", "Principal": {"Service": "ec2.amazonaws.com"},
            "Action": "sts:AssumeRole",
        }]}
        self.aws("iam", "create-role", "--role-name", ROLE,
                 "--description", "pk-solver runs: read and write the run bucket",
                 "--assume-role-policy-document", json.dumps(trust),
                 "--tags", f"Key=pk-project,Value={PROJECT}")
        policy = {"Version": "2012-10-17", "Statement": [
            {"Effect": "Allow", "Action": "s3:ListBucket",
             "Resource": f"arn:aws:s3:::{bucket}"},
            {"Effect": "Allow", "Action": ["s3:GetObject", "s3:PutObject"],
             "Resource": f"arn:aws:s3:::{bucket}/*"},
        ]}
        self.aws("iam", "put-role-policy", "--role-name", ROLE, "--policy-name", "pk-solver-s3",
                 "--policy-document", json.dumps(policy))

    def make_instance_profile(self) -> None:
        self.aws("iam", "create-instance-profile", "--instance-profile-name", INSTANCE_PROFILE,
                 "--tags", f"Key=pk-project,Value={PROJECT}")
        self.aws("iam", "add-role-to-instance-profile", "--instance-profile-name",
                 INSTANCE_PROFILE, "--role-name", ROLE)

    def make_security_group(self, vpc: str) -> None:
        self.aws("ec2", "create-security-group", "--group-name", SECURITY_GROUP,
                 "--description", "pk-solver runs: nothing in, everything out",
                 "--vpc-id", vpc,
                 "--tag-specifications", json.dumps([{
                     "ResourceType": "security-group",
                     "Tags": [{"Key": "pk-project", "Value": PROJECT}],
                 }]))

    # The plan of a launch.

    def plan(
        self,
        run: str,
        config: str,
        iterations: int,
        start: int,
        instance_name: str,
        spot: bool,
        solver_args: List[str],
        speed: Optional[float],
        memory_gb: Optional[float],
        bucket_files: bool,
        cap_hours: Optional[float],
        idle_minutes: float = IDLE_MINUTES,
    ) -> Tuple[cost.InstanceType, Optional[str], cost.Estimate]:
        """Prints the instance, its memory, the price, the time and the cost; the instance
        type, the zone to launch in and the estimate. Raises if the run would not fit."""
        account = self.account()
        instance = self.instance_type(instance_name)
        self.out(f"Run          {run}: config {config}, to {iterations:,} iterations"
                 + (f", from {start:,}" if start else ""))
        self.out(f"Account      {account}, {self.aws.region}: billed there")
        self.out(f"Instance     {instance.name}, {instance.vcpus} vCPUs on {instance.cores} "
                 f"cores, {instance.memory_gb:.1f} GB, {instance.arch}, "
                 + ("spot, one-time" if spot else "on demand"))

        if memory_gb is None:
            raise LaunchError("give --memory-gb, or build the solver with `cargo build --release` "
                              "so that the launch can run estimate-preflop")
        needed = memory_gb + (BUCKET_FILES_GB if bucket_files else 0.0) + OS_MEMORY_GB
        self.out(f"Memory       the game needs {memory_gb:.2f} GB; with the bucket files and the "
                 f"system, {needed:.2f} GB of the instance's {instance.memory_gb:.1f} GB")
        if needed > instance.memory_gb:
            raise LaunchError(f"{instance.name} has {instance.memory_gb:.1f} GB, under the "
                              f"{needed:.2f} GB the run needs")

        quota = self.quota(instance, spot)
        if quota is not None:
            kind = "spot" if spot else "on-demand"
            self.out(f"Quota        {instance.vcpus} of the account's {quota:.0f} {kind} vCPUs "
                     f"for the standard families")
            if instance.vcpus > quota:
                raise LaunchError(
                    f"{instance.name} needs {instance.vcpus} vCPUs, over the {kind} quota of "
                    f"{quota:.0f}; ask for more in Service Quotas, or take a smaller instance")

        on_demand = self.on_demand_price(instance.name)
        zone = None
        if spot:
            prices = self.spot_prices(instance.name)
            if not prices:
                raise LaunchError(f"no spot price for {instance.name} in {self.aws.region}")
            zone = cost.cheapest_zone(prices)
            others = ", ".join(f"{z} {cost.dollars(p)}" for z, p in prices.items() if z != zone)
            price = prices[zone]
            note = (f"spot {cost.dollars(price)} an hour now in {zone}"
                    + (f" ({others})" if others else "")
                    + f"; on demand {cost.dollars(on_demand)}, the most spot can charge")
        else:
            price = on_demand
            note = f"on demand {cost.dollars(on_demand)} an hour"

        if speed is not None:
            speed_note = "measured, as given"
        else:
            speed = cost.assumed_speed(config, instance)
            if speed is None:
                raise LaunchError(f"give --speed: there is no measured speed for config {config}")
            speed_note = (f"assumed: {cost.ASSUMED_SPEED_PER_CORE[config.lower()]:,.0f} a core "
                          f"(#68, one thread on the laptop) on {instance.cores} cores; the scaling "
                          f"past 16 threads is unmeasured")
        estimate = cost.estimate(
            iterations=iterations,
            start=start,
            speed=speed,
            speed_note=speed_note,
            discount_every=parse_count(solver_option(solver_args, "--discount-every", "1000000")),
            discount_epochs=int(solver_option(solver_args, "--discount-epochs", "40")),
            checkpoint_minutes=float(solver_option(solver_args, "--checkpoint-minutes", "20")),
            price=price,
            price_note=note,
            on_demand=on_demand,
            disk_gb=DISK_GB,
            cap_hours=cap_hours,
        )
        if estimate.cap_hours * 60 < STOP_MINUTES + 5:
            raise LaunchError(f"the cap is under {STOP_MINUTES + 5} minutes")
        for line in cost.describe(estimate):
            self.out(line)
        self.out(f"Shutdown     on completion, by the run; after {idle_minutes:g} idle minutes, by "
                 f"the watchdog; {STOP_MINUTES} minutes before the cap, the solve checkpoints and "
                 f"ends; at the cap the system powers off; each shutdown terminates the instance")
        if spot:
            self.out("Spot         on the two-minute interruption notice the solve checkpoints "
                     "and syncs to S3; relaunch the run to go on")
        return instance, zone, estimate

    def confirm(self, yes: bool) -> bool:
        if yes:
            return True
        return self.ask("Launch it? Type yes to launch: ").strip() == "yes"

    def preconditions(self, bucket: str) -> str:
        """The security group to launch in, once setup's resources are all there."""
        missing = []
        if not self.aws.ok("s3api", "head-bucket", "--bucket", bucket):
            missing.append(f"the bucket {bucket}")
        if not self.aws.ok("iam", "get-instance-profile", "--instance-profile-name",
                           INSTANCE_PROFILE):
            missing.append(f"the instance profile {INSTANCE_PROFILE}")
        vpc = self.default_vpc()
        group = self.security_group(vpc) if vpc else None
        if group is None:
            missing.append(f"the security group {SECURITY_GROUP}")
        if missing:
            raise LaunchError(f"{', '.join(missing)} missing: run `python aws/launch.py setup`")
        return group

    def user_data_template(self, commit: str) -> str:
        """The user data as the run's commit has it, not as the working tree does."""
        try:
            return self.git("show", f"{commit}:{USER_DATA_PATH}") + "\n"
        except subprocess.CalledProcessError as error:
            raise LaunchError(
                f"cannot read {USER_DATA_PATH} at the run's commit {commit[:12]}: "
                f"{(error.stderr or '').strip() or 'git show failed'}; fetch that commit first"
            ) from None

    def start_instance(
        self,
        run: str,
        commit: str,
        bucket: str,
        instance: cost.InstanceType,
        zone: Optional[str],
        spot: bool,
        estimate: cost.Estimate,
        group: str,
        idle_minutes: float,
    ) -> dict:
        values = {
            "BUCKET": bucket,
            "RUN": run,
            "REGION": self.aws.region,
            "WORK": WORK,
            "FLAGS": FLAGS,
            "CAP_MINUTES": str(math.ceil(estimate.cap_hours * 60)),
            "STOP_MINUTES": str(STOP_MINUTES),
            "IDLE_MINUTES": f"{idle_minutes:g}",
        }
        user_data = render_user_data(self.user_data_template(commit), values)
        with tempfile.TemporaryDirectory() as folder:
            path = Path(folder) / "user-data.sh"
            path.write_bytes(user_data.encode())
            answer = self.aws(*run_instances_args(run, instance, zone, spot, group, path))
        launched = answer["Instances"][0]
        self.out(f"Launched     {launched['InstanceId']} in "
                 f"{launched['Placement']['AvailabilityZone']}")
        self.out(f"Watch        python aws/launch.py status {run}")
        self.out(f"Logs         s3://{bucket}/runs/{run}/logs/")
        self.out(f"Terminate    python aws/launch.py terminate {run}")
        return launched

    # The commands.

    def memory(self, a: argparse.Namespace) -> Optional[float]:
        if a.memory_gb is not None:
            return a.memory_gb
        return self.estimate_memory(a.config, a.buckets)

    def estimate(self, a: argparse.Namespace) -> None:
        check_run_name(a.run)
        check_solver_args(a.solver_args)
        self.plan(a.run, a.config, a.iterations, 0, a.instance_type, not a.on_demand,
                  a.solver_args, a.speed, self.memory(a), a.buckets is not None, a.max_hours,
                  a.idle_minutes)

    def launch(self, a: argparse.Namespace) -> Optional[dict]:
        check_run_name(a.run)
        check_solver_args(a.solver_args)
        bucket = bucket_name(self.account(), self.aws.region)
        group = self.preconditions(bucket)
        if self.aws.ok("s3api", "head-object", "--bucket", bucket, "--key",
                       f"runs/{a.run}/run.json"):
            raise LaunchError(f"the run {a.run} exists already: relaunch it, or name another")
        digest = buckets_digest(a.buckets) if a.buckets else None
        commit = self.git("rev-parse", "HEAD")
        memory_gb = self.memory(a)
        instance, zone, estimate = self.plan(
            a.run, a.config, a.iterations, 0, a.instance_type, not a.on_demand, a.solver_args,
            a.speed, memory_gb, digest is not None, a.max_hours, a.idle_minutes)
        self.out(f"Source       commit {commit[:12]}, built on the instance")
        if self.git("status", "--porcelain", "--untracked-files=no"):
            self.out("             uncommitted changes are not in it")
        if a.idle_test:
            self.out("Idle test    the runner will not solve: only the watchdog ends the instance")
        if not self.confirm(a.yes):
            self.out("Nothing launched.")
            return None
        prefix = f"s3://{bucket}/runs/{a.run}/"
        with tempfile.TemporaryDirectory() as folder:
            archive = Path(folder) / "source.tar.gz"
            self.git("archive", "--format=tar.gz", "-o", str(archive), commit)
            self.aws("s3", "cp", str(archive), prefix + "source.tar.gz", "--only-show-errors")
            if digest:
                key = f"buckets/{digest}/"
                if len(self.object_names(bucket, key)) < 3:
                    self.out(f"Uploading    the bucket files from {a.buckets} to {key}")
                    self.aws("s3", "sync", str(a.buckets), f"s3://{bucket}/{key}",
                             "--exclude", "*", "--include", "*.pkb", "--only-show-errors")
            settings = {
                "run": a.run,
                "commit": commit,
                "config": a.config,
                "iterations": a.iterations,
                "solver_args": a.solver_args,
                "buckets": f"buckets/{digest}" if digest else None,
                "instance_type": instance.name,
                "spot": not a.on_demand,
                "speed": estimate.speed,
                # A relaunch keeps a measured speed only on the same instance type.
                "speed_measured": a.speed is not None,
                "speed_instance_type": instance.name,
                "memory_gb": memory_gb,
                "idle_test": bool(a.idle_test),
                "created": now_iso(),
            }
            path = Path(folder) / "run.json"
            path.write_text(json.dumps(settings, indent=2) + "\n")
            self.aws("s3", "cp", str(path), prefix + "run.json", "--only-show-errors")
        return self.start_instance(a.run, commit, bucket, instance, zone, not a.on_demand,
                                   estimate, group, a.idle_minutes)

    def relaunch(self, a: argparse.Namespace) -> Optional[dict]:
        check_run_name(a.run)
        bucket = bucket_name(self.account(), self.aws.region)
        group = self.preconditions(bucket)
        settings = self.read_json(bucket, f"runs/{a.run}/run.json")
        if settings is None:
            raise LaunchError(f"there is no run {a.run}; launch it first")
        status = self.read_json(bucket, f"runs/{a.run}/status.json")
        if status and status.get("outcome") == "done":
            raise LaunchError(f"the run {a.run} is done")
        running = self.instances(a.run)
        if running:
            ids = ", ".join(i["InstanceId"] for i in running)
            raise LaunchError(f"the run {a.run} has an instance already: {ids}")
        names = self.object_names(bucket, f"runs/{a.run}/checkpoints/")
        found = [int(m.group(1)) for m in
                 (re.match(r"^checkpoint-(\d{12})\.pkc$", n) for n in names) if m]
        start = max(found) if found else 0
        if status:
            self.out(f"Last         {status.get('outcome')} at {status.get('iterations')} "
                     f"iterations on {status.get('instance')}")
        commit = settings.get("commit")
        if not commit:
            raise LaunchError(f"the run {a.run}'s run.json names no commit")
        spot = settings.get("spot", True) and not a.on_demand
        instance_name = a.instance_type or settings["instance_type"]
        instance, zone, estimate = self.plan(
            a.run, settings["config"], int(settings["iterations"]), start, instance_name, spot,
            settings.get("solver_args", []), relaunch_speed(settings, instance_name, a.speed),
            a.memory_gb or settings.get("memory_gb"), bool(settings.get("buckets")),
            a.max_hours, a.idle_minutes)
        self.out(f"Source       commit {commit[:12]}, as launched, with its user data")
        if not self.confirm(a.yes):
            self.out("Nothing launched.")
            return None
        return self.start_instance(a.run, commit, bucket, instance, zone, spot, estimate, group,
                                   a.idle_minutes)

    def status(self, a: argparse.Namespace) -> None:
        bucket = bucket_name(self.account(), self.aws.region)
        instances = self.instances(a.run)
        if not instances:
            self.out("Instances    none running" + (f" for {a.run}" if a.run else ""))
        for i in instances:
            run = next((t["Value"] for t in i.get("Tags", []) if t["Key"] == "pk-run"), "?")
            self.out(f"Instance     {i['InstanceId']} {i['State']['Name']}, {i['InstanceType']}, "
                     f"{i.get('InstanceLifecycle', 'on-demand')}, run {run}, launched "
                     f"{i['LaunchTime']}")
        runs = [a.run] if a.run else self.run_names(bucket)
        for run in runs:
            status = self.read_json(bucket, f"runs/{run}/status.json")
            names = self.object_names(bucket, f"runs/{run}/checkpoints/")
            newest = max((n for n in names if n.startswith("checkpoint-")), default=None)
            said = "no status yet"
            if status:
                said = status["outcome"]
                if status.get("iterations") is not None:
                    said += f" at {status['iterations']}"
                if status.get("reason"):
                    said += " (" + status["reason"] + ")"
            self.out(f"Run          {run}: {said}; newest checkpoint {newest or 'none'}")

    def terminate(self, a: argparse.Namespace) -> None:
        instances = [i for i in self.instances(a.run) if i["State"]["Name"] != "shutting-down"]
        if not instances:
            self.out(f"Terminate    no instance of {a.run} to terminate")
            return
        ids = [i["InstanceId"] for i in instances]
        answer = self.aws("ec2", "terminate-instances", "--instance-ids", *ids)
        for change in answer["TerminatingInstances"]:
            self.out(f"Terminate    {change['InstanceId']}: {change['PreviousState']['Name']} to "
                     f"{change['CurrentState']['Name']}")
        if a.wait:
            self.aws("ec2", "wait", "instance-terminated", "--instance-ids", *ids)
            self.out(f"Terminated   {', '.join(ids)}")


def parser() -> argparse.ArgumentParser:
    top = argparse.ArgumentParser(prog="launch.py", description=__doc__.splitlines()[0])
    top.add_argument("--profile", default=PROFILE)
    top.add_argument("--region", default=REGION)
    commands = top.add_subparsers(dest="command", required=True)

    setup = commands.add_parser("setup", help="make the bucket, role and security group")
    setup.add_argument("--yes", action="store_true", help="make them without asking")

    def solve_options(command: argparse.ArgumentParser, new: bool) -> None:
        if new:
            command.add_argument("--run", required=True, help="the run's name, such as a-seed1")
            command.add_argument("--config", required=True, help="the config, such as a")
            command.add_argument("--iterations", required=True, type=parse_count)
            command.add_argument("--instance-type", required=True)
            command.add_argument("--buckets", type=Path,
                                 help="the folder of the bucket files; leave out with "
                                      "--categories after --")
        else:
            command.add_argument("run")
            command.add_argument("--instance-type", help="[default: the run's]")
        command.add_argument("--on-demand", action="store_true", help="instead of spot")
        command.add_argument("--speed", type=float,
                             help="iterations a second, measured [default: for config A, #68's]")
        command.add_argument("--memory-gb", type=float,
                             help="the game's memory [default: by estimate-preflop]")
        command.add_argument("--max-hours", type=float,
                             help="the cap [default: half again the estimate, and half an hour]")
        command.add_argument("--idle-minutes", type=float, default=IDLE_MINUTES)
        command.add_argument("--yes", action="store_true", help="launch without asking")

    estimate = commands.add_parser("estimate", help="print the cost of a launch, and launch nothing")
    solve_options(estimate, new=True)
    launch = commands.add_parser("launch", help="launch a run")
    solve_options(launch, new=True)
    launch.add_argument("--idle-test", action="store_true",
                        help="a test of the watchdog: the runner builds and fetches, then waits")
    relaunch = commands.add_parser("relaunch", help="launch a run again, from its checkpoints")
    solve_options(relaunch, new=False)

    status = commands.add_parser("status", help="the instances, and the runs in S3")
    status.add_argument("run", nargs="?")
    terminate = commands.add_parser("terminate", help="terminate a run's instance now")
    terminate.add_argument("run")
    terminate.add_argument("--wait", action="store_true", help="until it is terminated")
    return top


def main(argv: Optional[List[str]] = None) -> int:
    argv = list(sys.argv[1:] if argv is None else argv)
    solver_args: List[str] = []
    if "--" in argv:
        at = argv.index("--")
        argv, solver_args = argv[:at], argv[at + 1:]
    args = parser().parse_args(argv)
    args.solver_args = solver_args
    if solver_args and args.command not in ("estimate", "launch"):
        print("launch.py: options after -- are for estimate and launch only", file=sys.stderr)
        return 2
    launcher = Launcher(Aws(args.profile or None, args.region))
    try:
        if args.command == "setup":
            launcher.setup(args.yes)
        else:
            getattr(launcher, args.command)(args)
    except (LaunchError, AwsError) as error:
        sys.stdout.flush()
        print(f"launch.py: {error}", file=sys.stderr)
        return 1
    return 0


if __name__ == "__main__":
    sys.exit(main())
