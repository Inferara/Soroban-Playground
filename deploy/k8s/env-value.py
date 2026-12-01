#!/usr/bin/env python3
"""Prints the value a manifest gives an environment variable, read as YAML (so quoting, inline
maps and comments don't matter). apply.sh uses it for MCP_MIN_VERSION.

    deploy/k8s/env-value.py <manifest> <NAME>

Prints the value and exits 0 if every container that sets NAME sets it to the same literal
value; prints nothing and exits 0 if none does. Exits 1, with the reason on stderr, if a
container takes NAME from somewhere else (valueFrom), if containers disagree, or if NAME
appears in the manifest somewhere a container's env doesn't account for (so a form this
script doesn't read can't skip a check). Exits 2 if PyYAML isn't installed.
"""
import re
import sys

try:
    import yaml
except ImportError:
    print("PyYAML is not installed (pip install pyyaml)", file=sys.stderr)
    sys.exit(2)


def containers(doc):
    """Every container and init container in a Deployment/Pod-like document."""
    if not isinstance(doc, dict):
        return
    spec = doc.get("spec") or {}
    pod = (spec.get("template") or {}).get("spec") if isinstance(spec, dict) else None
    for owner in (pod, spec if doc.get("kind") == "Pod" else None):
        if isinstance(owner, dict):
            for key in ("initContainers", "containers"):
                for container in owner.get(key) or []:
                    if isinstance(container, dict):
                        yield container


def main(path, name):
    text = open(path, encoding="utf-8").read()
    values, problems, found = set(), [], 0
    for doc in yaml.safe_load_all(text):
        for container in containers(doc):
            for entry in container.get("env") or []:
                if not isinstance(entry, dict) or entry.get("name") != name:
                    continue
                found += 1
                where = f"container {container.get('name')!r}"
                if "valueFrom" in entry:
                    problems.append(f"{where} takes {name} from valueFrom, not a literal value")
                else:
                    values.add(str(entry.get("value", "")).strip())
    if len(values) > 1:
        problems.append(f"containers set {name} to different values: {', '.join(sorted(values))}")
    # Every mention of the name outside comments must be one the parser read as an env entry.
    mentions = sum(
        1 for line in text.splitlines() if re.search(rf"\b{re.escape(name)}\b", line.split("#", 1)[0])
    )
    if mentions > found:
        problems.append(f"{name} appears {mentions} times outside comments, but only {found} env entries set it")
    if problems:
        print("; ".join(problems), file=sys.stderr)
        return 1
    if values:
        print(values.pop())
    return 0


if __name__ == "__main__":
    if len(sys.argv) != 3:
        print(__doc__, file=sys.stderr)
        sys.exit(2)
    sys.exit(main(sys.argv[1], sys.argv[2]))
