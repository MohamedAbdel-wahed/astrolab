"""One JSON document in, the same out with sorted keys and one member a line, without the top-level
members named as arguments: the `canon` of go/main.go, for the runs that do not build Go."""
import json
import sys

document = json.load(sys.stdin, parse_float=lambda text: {"number": text})
for name in sys.argv[1:]:
    document.pop(name, None)
json.dump(document, sys.stdout, indent=1, sort_keys=True, ensure_ascii=False)
print()
