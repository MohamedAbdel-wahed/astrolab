package astrolab

import (
	"bytes"
	"errors"
	"fmt"
	"maps"
	"regexp"
	"slices"
	"strconv"
	"strings"
)

var bareKey = regexp.MustCompile(`^[A-Za-z0-9_-]+$`)

// encodeTOML writes the subset of TOML the engine's configuration needs: tables, arrays of
// tables, strings, booleans, integers and lists of those. A nil value is an absent key. A float
// is refused: every number in the configuration is a count. Keys are sorted, so the same
// settings always give the same bytes, which astrolab:doctor compares.
func encodeTOML(tree map[string]any) ([]byte, error) {
	var out bytes.Buffer
	if err := writeTable(&out, "", tree); err != nil {
		return nil, err
	}
	return out.Bytes(), nil
}

func writeTable(out *bytes.Buffer, path string, table map[string]any) error {
	var tables []string
	for _, key := range slices.Sorted(maps.Keys(table)) {
		switch value := table[key].(type) {
		case nil:
		case map[string]any, []map[string]any:
			tables = append(tables, key)
		default:
			text, err := tomlValue(value)
			if err != nil {
				return err
			}
			fmt.Fprintf(out, "%s = %s\n", tomlKey(key), text)
		}
	}
	for _, key := range tables {
		name := tomlKey(key)
		if path != "" {
			name = path + "." + name
		}
		switch value := table[key].(type) {
		case map[string]any:
			fmt.Fprintf(out, "\n[%s]\n", name)
			if err := writeTable(out, name, value); err != nil {
				return err
			}
		case []map[string]any:
			for _, item := range value {
				fmt.Fprintf(out, "\n[[%s]]\n", name)
				if err := writeTable(out, name, item); err != nil {
					return err
				}
			}
		}
	}
	return nil
}

func tomlKey(key string) string {
	if bareKey.MatchString(key) {
		return key
	}
	return tomlString(key)
}

func tomlValue(value any) (string, error) {
	switch v := value.(type) {
	case string:
		return tomlString(v), nil
	case bool:
		return strconv.FormatBool(v), nil
	case int, int8, int16, int32, int64, uint, uint8, uint16, uint32, uint64:
		return fmt.Sprintf("%d", v), nil
	case []string:
		items := make([]string, len(v))
		for i, item := range v {
			items[i] = tomlString(item)
		}
		return "[" + strings.Join(items, ", ") + "]", nil
	case []any:
		items := make([]string, len(v))
		for i, item := range v {
			text, err := tomlValue(item)
			if err != nil {
				return "", err
			}
			items[i] = text
		}
		return "[" + strings.Join(items, ", ") + "]", nil
	}
	return "", errors.New("a setting holds a value that cannot be written as TOML")
}

// tomlString is a TOML basic string. strconv.Quote is not one: TOML has no \x escape.
func tomlString(s string) string {
	var out strings.Builder
	out.WriteByte('"')
	for _, r := range s {
		switch {
		case r == '"' || r == '\\':
			out.WriteByte('\\')
			out.WriteRune(r)
		case r == '\n':
			out.WriteString(`\n`)
		case r == '\t':
			out.WriteString(`\t`)
		case r < 0x20 || r == 0x7f:
			fmt.Fprintf(&out, `\u%04x`, r)
		default:
			out.WriteRune(r)
		}
	}
	out.WriteByte('"')
	return out.String()
}
