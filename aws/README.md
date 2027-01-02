# Runs on AWS

`aws/` launches a preflop solve on one EC2 instance, prints what it will cost first, and makes
sure the instance does not outlive the run ([#70](https://github.com/Ollienel777/poker-solver/issues/70),
DECISIONS P115). A forgotten $4-an-hour instance costs about $3,000 a month, so every path out of
a run ends in a shutdown, and every shutdown terminates the instance.

Everything is Python 3 with the standard library only, and the AWS CLI. The laptop needs the CLI
signed in (`aws login --profile skein`); the instance is Amazon Linux 2023, which has both.

## Files

| File | Where it runs | What it does |
| --- | --- | --- |
| `launch.py` | the laptop | `setup`, `estimate`, `launch`, `relaunch`, `status`, `terminate` |
| `cost.py` | the laptop | the time and cost estimate |
| `awscli.py` | the laptop | the AWS CLI with a profile and a region |
| `instance/user-data.sh` | the instance, at boot | schedules the cap, fetches the source, starts the three below (the runner only once the watchdog says it is up), shuts down when the runner ends; read from the run's commit, so it matches the scripts in its source |
| `instance/runner.py` | the instance | builds the solver, fetches the buckets and the newest checkpoints, solves, syncs to S3, records the outcome, shuts down |
| `instance/watchdog.py` | the instance | shuts down after 15 idle minutes, leaving an `idle` status and the logs in S3 first; stops the solve 10 minutes before the cap |
| `instance/spot.py` | the instance | on the two-minute spot notice, stops the solve with a checkpoint |
| `instance/imds.py` | the instance | the instance metadata service, IMDSv2 |
| `tests/` | anywhere | the offline tests |

## How an instance ends

| Path | Who | What happens |
| --- | --- | --- |
| The run completes | the runner | the checkpoint at the run's iterations is synced, `status.json` says `done`, `shutdown -h now` |
| The run fails | the runner, and the user data's `trap` | the error and the log's tail go to `status.json`, then the shutdown; if the runner itself dies, or the cap cannot be scheduled, or the watchdog does not start, the user data's `trap` uploads the boot log and shuts down |
| Nothing is running | the watchdog | under half a core busy in every minute for 15 minutes: `status.json` says `idle` (unless the runner wrote a status) and both logs go up, for 20 s at most, then `shutdown -h now`, and a forced power-off 3 minutes later if the instance is still up |
| The cap nears | the watchdog | 10 minutes before the cap it writes the stop file; the solver checkpoints and ends; the runner syncs and shuts down |
| The cap | the system | `shutdown -h +MINUTES`, scheduled before anything else at boot, powers off whatever happens; it records nothing, but the runner uploads both logs with every minute's sync |
| Spot interruption | the spot handler | on the notice it writes the stop file; the solver checkpoints within the two minutes, the runner syncs every 5 s, then shuts down; EC2 terminates the instance anyway |

The instance launches with `--instance-initiated-shutdown-behavior terminate`, and a spot instance
as a one-time request that terminates on interruption, so a shutdown leaves nothing running or
stopped; the root volume is deleted with it. `python aws/launch.py status` lists every instance of
the project that is not terminated.

The solver stops on a file: `solve-preflop --stop-file FILE` looks for it every second, and once
it is there stops between iterations, writes a checkpoint and its strategy file, removes the file
and exits 0. On #68's laptop a config A checkpoint with its strategy file took about 45 s, inside
the notice's two minutes.

## Setup, once

```bash
python aws/launch.py setup
```

It lists what is missing and makes it once told `yes`: the bucket `pk-solver-ACCOUNT-REGION`
(public access blocked, versioned, old versions and cut-off uploads expired), the role and instance
profile `pk-solver-instance`, which may only list, read and write that bucket, and the security
group `pk-solver` in the default VPC, which lets nothing in. There is no SSH key and no inbound
port: a run reports through S3.

## A run

```bash
python aws/launch.py estimate --run a-seed1 --config a --iterations 1,000,000,000 --instance-type c7a.8xlarge
python aws/launch.py launch --run a-seed1 --config a --iterations 1,000,000,000 --instance-type c7a.8xlarge --buckets ../poker-solver-gate-hu/buckets -- --seed 1 --strategy-interval 10000
```

Before it launches, `launch` prints the account it bills, the instance, the game's memory against
the instance's (from `solver estimate-preflop`, or `--memory-gb`), the account's vCPU quota, the
spot price in each zone and the on-demand price, the speed, the time, the expected cost and the most
the run can cost, and how it shuts down; then it waits for `yes`. It launches spot in the cheapest
zone unless given `--on-demand`.

- **Speed.** `--speed` is iterations a second, measured. Without it, only config A has a speed:
  #68's 6,000 a core from one thread on the laptop, times the instance's cores, which #68 left
  unmeasured past 16 threads. Time a few million iterations at the run's thread count first (#71).
  `run.json` records whether the speed was measured and on which instance type; a relaunch keeps a
  measured speed only on that type, and otherwise takes the assumed one or asks for `--speed`.
- **Cap.** `--max-hours`, by default half again the estimate and half an hour. The most a run can
  cost is the cap at the on-demand price, since spot can rise that far.
- **Source.** The repository at HEAD, by `git archive`; the instance builds `solver` from it with
  the toolchain of `rust-toolchain.toml`. Uncommitted changes are not in it, and the launch says so.
  The user data is read from the same commit, by `git show`, at the launch and at every relaunch,
  so that it always passes the options the run's own scripts take.
- **Bucket files.** Uploaded once to `buckets/<hash>/`, the first 16 hex digits of a SHA-256 of the
  three files, and synced down by each instance. A resume must play on the same files, which the
  checkpoint checks.

S3 holds the run in `s3://BUCKET/runs/RUN/`: `source.tar.gz`, `run.json`, `checkpoints/`, synced
every minute and never pruned, `logs/INSTANCE.log` and `logs/INSTANCE-boot.log`, uploaded with
each sync and at the end, and `status.json`: `done`, `interrupted`, `capped`, `stopped` or `failed`
from the runner, or `idle` from the watchdog, with the newest checkpoint's iterations.

```bash
python aws/launch.py status a-seed1
python aws/launch.py relaunch a-seed1
python aws/launch.py terminate a-seed1 --wait
```

`relaunch` launches a run that was interrupted, capped or failed, from its newest checkpoint in S3,
with the settings and the commit in `run.json`, and prints the cost of the iterations left. It
refuses a run that is done or has an instance, or whose commit is not in the local repository. `terminate` terminates a run's instances now, losing at most the time
since the last checkpoint.

## Tests

```bash
python -m unittest discover -s aws/tests -t aws/tests
```

They run offline in about 20 s, on Windows (with Git's bash) and on Linux, and CI runs them:

- the cost estimate, from price lists and spot histories shaped as AWS gives them;
- the launch against a fake CLI: what it prints, what it refuses, what it uploads, and the
  `run-instances` call (spot, terminate on shutdown, IMDSv2, the zone, the rendered user data);
- the watchdog's timing on a clock of the test's making: the shutdown exactly 15 idle minutes after
  the load goes, a forced power-off 3 minutes after, one busy minute restarting the count, a
  single-threaded checkpoint not counting as idle, the stop 10 minutes before the cap, and the record
  uploaded before the shutdown, which still comes on time when the record or the shutdown
  raises, and a failed sample that does not end the watchdog;
- the idle record through a fake CLI: the `idle` status with the newest checkpoint and both logs, a
  status this instance's runner wrote never overwritten, the last instance's replaced after a
  relaunch, and a refused, a hanging and a missing upload each returning by the deadline, with the
  shutdown after it;
- the relaunch: the user data of the run's commit, a commit not in the repository refused, and the
  speed kept on the same instance type and dropped on another;
- the spot handler against a mock metadata service: tokens on every request, a token fetched again
  when it expires, the stop file and the flag on the notice, polling only on an on-demand instance;
- the runner on a folder standing in for S3 and a script standing in for the solver: a run to
  `done`, a resume from the newest two checkpoints, a spot notice and a cap each ending in a synced
  checkpoint, a failure, an error before the solve, S3 refusing writes, and a shutdown in every case;
- the user data under bash with a fake `aws` and `shutdown`: the cap scheduled first, and a
  shutdown when the runner ends, when it fails, when the source cannot be fetched, when the cap
  cannot be scheduled, and when the watchdog exits at once, before the runner starts; and every
  option it gives a script, against that script's parser.

The stop file itself is tested in Rust, in `crates/cli/tests/preflop.rs`.
