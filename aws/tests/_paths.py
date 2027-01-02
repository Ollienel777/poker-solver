"""Puts `aws/` and `aws/instance/` on the path, as the scripts there find each other."""

import sys
from pathlib import Path

AWS = Path(__file__).resolve().parent.parent
INSTANCE = AWS / "instance"
TESTS = AWS / "tests"

for folder in (AWS, INSTANCE):
    if str(folder) not in sys.path:
        sys.path.insert(0, str(folder))
