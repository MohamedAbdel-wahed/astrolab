package astrolabtest_test

import (
	"testing"

	"go.laravel.com/laraveltest"

	laravel "go.laravel.com"

	astrolab "github.com/MohamedAbdel-wahed/laravel-astrolab/adapters/go"
	"github.com/MohamedAbdel-wahed/laravel-astrolab/adapters/go/astrolabtest"
)

func ExampleNew() {
	// In an application: client := tests.New(t), from the options in bootstrap/app.go.
	_ = func(t *testing.T, options laravel.Options) {
		client := laraveltest.New(t, options)
		analytics := astrolabtest.New(t, client)
		analytics.Report("daily-revenue", astrolab.Row{"city": "Cairo", "revenue": astrolabtest.Money{Minor: 45075, Currency: "EGP", Scale: 2}})

		client.Get("/orders/1/pay").AssertOK()

		analytics.AssertTracked("order_paid", func(e astrolabtest.Event) bool {
			return e.Props["city"] == "Cairo"
		})
		analytics.AssertTrackedCount("order_paid", 1)
		analytics.AssertNotTracked("refund")
	}
}
