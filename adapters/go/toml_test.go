package astrolab

import "testing"

func TestEncodeTOML(t *testing.T) {
	got, err := encodeTOML(map[string]any{
		"b": map[string]any{
			"list":      []string{"x", "y"},
			"empty":     []string{},
			"quote":     "a\"b\\c\n\x01é",
			"on":        true,
			"n":         7,
			"unset":     nil,
			"rules":     []map[string]any{{"match": "/a"}, {"match": "/b"}},
			"odd key.x": "v",
		},
		"a": map[string]any{"z": int64(1)},
	})
	if err != nil {
		t.Fatal(err)
	}
	want := `
[a]
z = 1

[b]
empty = []
list = ["x", "y"]
n = 7
"odd key.x" = "v"
on = true
quote = "a\"b\\c\n\u0001é"

[[b.rules]]
match = "/a"

[[b.rules]]
match = "/b"
`
	if string(got) != want {
		t.Fatalf("got:\n%s", got)
	}
}

func TestEncodeTOMLRefusesAFloat(t *testing.T) {
	if _, err := encodeTOML(map[string]any{"limits": map[string]any{"timeout_ms": 1.5}}); err == nil {
		t.Fatal("a float was written")
	}
}
