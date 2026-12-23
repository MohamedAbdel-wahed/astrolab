package astrolab_test

import (
	"os"
	"regexp"
	"testing"
)

// Every code the core can emit has a constant here. Skipped outside the repository.
func TestEveryCoreErrorCodeHasAConstant(t *testing.T) {
	core, err := os.ReadFile("../../core/src/error.rs")
	if err != nil {
		t.Skip("core/src/error.rs is not present")
	}
	var constants []byte
	for _, name := range []string{"engine_error.go", "errors.go"} {
		source, err := os.ReadFile(name)
		if err != nil {
			t.Fatal(err)
		}
		constants = append(constants, source...)
	}
	table := regexp.MustCompile(`(?s)pub fn code\(&self\).*?\n    \}\n`).Find(core)
	codes := regexp.MustCompile(`=> "([a-z_]+)"`).FindAllSubmatch(table, -1)
	if len(codes) == 0 {
		t.Fatal("no code found in core/src/error.rs")
	}
	for _, code := range codes {
		if !regexp.MustCompile(`Code\w+ += "` + string(code[1]) + `"\n`).Match(constants) {
			t.Errorf("no constant for %s", code[1])
		}
	}
}
