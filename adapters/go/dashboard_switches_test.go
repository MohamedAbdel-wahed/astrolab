package astrolab

import (
	"testing"

	laravel "go.laravel.com"
	"go.laravel.com/config"
	"go.laravel.com/laraveltest"
)

func TestSwitchWords(t *testing.T) {
	for text, want := range map[string]bool{
		"true": true, "1": true, "on": true, "YES": true,
		"false": false, "0": false, "off": false, "No": false,
	} {
		for _, otherwise := range []bool{true, false} {
			if got := switchWord(text, otherwise); got != want {
				t.Errorf("switchWord(%q, %v) = %v", text, otherwise, got)
			}
		}
	}
	for _, text := range []string{"", "perhaps"} {
		if !switchWord(text, true) || switchWord(text, false) {
			t.Errorf("switchWord(%q) does not keep the default", text)
		}
	}
}

// settingsFor boots a package with env and returns the settings it read.
func settingsFor(t *testing.T, env map[string]string) (*Settings, *laraveltest.Client) {
	t.Helper()
	var read *Settings
	pkg := NewPackage(func(s *Settings) { read = s })
	client := laraveltest.New(t, laravel.Options{Packages: []laravel.Package{pkg}}, laraveltest.Env(env))
	return read, client
}

func TestDashboardSettingsFromTheEnvironment(t *testing.T) {
	s, _ := settingsFor(t, nil)
	if !s.Enabled || !s.Dashboard.Enabled || !s.LogsEnabled || s.Dashboard.Path != "astrolab" ||
		s.Dashboard.Domain != "" || s.Dashboard.Timezone != "UTC" || s.Dashboard.Authorize != nil {
		t.Errorf("defaults: %+v %v %v", s.Dashboard, s.Enabled, s.LogsEnabled)
	}

	s, _ = settingsFor(t, map[string]string{
		"ASTROLAB_DASHBOARD_ENABLED": "off", "ASTROLAB_DASHBOARD_PATH": "/admin/stats/",
		"ASTROLAB_DASHBOARD_DOMAIN": "stats.example.com", "ASTROLAB_LOGS_ENABLED": "0",
	})
	if s.Dashboard.Enabled || s.LogsEnabled || s.Dashboard.Domain != "stats.example.com" || s.dashboardOn() {
		t.Errorf("read: %+v %v", s.Dashboard, s.LogsEnabled)
	}
}

func TestBadDashboardSettingsStopTheApplication(t *testing.T) {
	for name, env := range map[string]map[string]string{
		"a parameter in the path": {"ASTROLAB_DASHBOARD_PATH": "stats/{id}"},
		"an unknown zone":         {"ASTROLAB_DASHBOARD_TIMEZONE": "Mars/Olympus"},
		"the server's zone":       {"ASTROLAB_DASHBOARD_TIMEZONE": "Local"},
	} {
		if err := startError(env); err == nil {
			t.Errorf("%s: the application started", name)
		}
		// With the pages off, their settings are nobody's business.
		env["ASTROLAB_DASHBOARD_ENABLED"] = "false"
		if err := startError(env); err != nil {
			t.Errorf("%s with the pages off: %v", name, err)
		}
	}
}

func startError(env map[string]string) error {
	_, err := laravel.New(laravel.Options{
		Config: laraveltest.Config(), Env: config.NewEnv(env),
		Packages: []laravel.Package{NewPackage()},
	})
	return err
}

func TestSwitchedOffNothingIsRecordedOrScheduled(t *testing.T) {
	env := map[string]string{"ASTROLAB_ENABLED": "false", "ASTROLAB_SCHEDULE": "true"}
	_, client := settingsFor(t, env)
	ctx := client.Context()
	sent := &recorder{}
	From(ctx).Transport().(*SwappableTransport).Swap(sent)

	if err := Track(ctx, "order_paid", Props{"amount": 1}); err != nil {
		t.Fatal(err)
	}
	if err := Track(ctx, "not a name", Props{"amount": 1.5}); err != nil {
		t.Fatalf("a refused event was checked: %v", err)
	}
	if err := TrackerFrom(ctx).Track(ctx, "order_paid", nil); err != nil {
		t.Fatal(err)
	}
	if err := TrackerFrom(ctx).Flush(ctx); err != nil {
		t.Fatal(err)
	}
	if len(sent.ops) != 0 {
		t.Fatalf("sent %v", sent.ops)
	}
	client.Command("schedule:list").AssertSuccessful().AssertOutputMissing("astrolab:")
}

func TestSwitchedOnTheMaintenanceIsScheduled(t *testing.T) {
	_, client := settingsFor(t, map[string]string{"ASTROLAB_SCHEDULE": "true"})
	client.Command("schedule:list").AssertSuccessful().AssertOutputContains("astrolab:compact")
}

type recorder struct{ ops []string }

func (r *recorder) Send(op string, _ map[string]any) (*Response, error) {
	r.ops = append(r.ops, op)
	return &Response{Result: map[string]any{}}, nil
}
