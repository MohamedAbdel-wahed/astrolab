<?php

namespace Tests\Feature;

use Astrolab\Exceptions\EngineUnavailable;
use Astrolab\Exceptions\FirstSeenUnavailable;
use Astrolab\Facades\Astrolab;
use Inertia\Testing\AssertableInertia as Page;
use Tests\StubTransport;
use Tests\TestCase;

class DashboardTest extends TestCase
{
    protected function setUp(): void
    {
        parent::setUp();
        $this->app['env'] = 'local';
    }

    private function panels(callable $assert): void
    {
        $this->get('/astrolab')->assertOk()->assertInertia(
            fn (Page $page) => $page->component('Dashboard')->loadDeferredProps(
                fn (Page $loaded) => $assert($loaded),
            ),
        );
    }

    public function test_panels_are_deferred_so_the_page_can_show_loading_states(): void
    {
        Astrolab::fake()->fakeResult([]);

        $this->get('/astrolab')->assertInertia(fn (Page $page) => $page
            ->component('Dashboard')
            ->missing('revenue')->missing('funnel')->missing('retention')->missing('endpoints'));
    }

    public function test_panels_show_the_fake_reports(): void
    {
        Astrolab::fake()
            ->fakeReport('daily-revenue', [
                ['bucket' => '2026-12-01T00:00:00+02:00', 'revenue' => 125000, 'orders' => 3],
                ['bucket' => '2026-12-02T00:00:00+02:00', 'revenue' => 50, 'orders' => 1],
            ])
            ->fakeReport('checkout-funnel', [
                ['step' => 1, 'event' => 'product_viewed', 'identities' => 100, 'conversion_from_start' => 1.0, 'conversion_from_previous' => 1.0],
                ['step' => 2, 'event' => 'order_paid', 'identities' => 25, 'conversion_from_start' => 0.25, 'conversion_from_previous' => 0.25],
            ])
            ->fakeReport('weekly-retention', [
                ['cohort' => '2026-11-02T00:00:00+02:00', 'offset' => 7, 'cohort_size' => 40, 'returned' => 10, 'rate' => 0.25, 'censored' => false],
            ])
            ->fakeResult([
                ['endpoint' => '/checkout', 'p95_request_time' => 1.84, 'requests' => 900],
            ]);

        $this->panels(fn (Page $page) => $page
            ->where('revenue.status', 'ok')
            ->where('revenue.currency', 'EGP')
            ->where('revenue.total.minor', 125050)
            ->where('revenue.total.amount', '1,250.50')
            ->where('revenue.orders', 4)
            ->where('revenue.days.1', ['day' => '2026-12-02', 'minor' => 50, 'amount' => '0.50', 'orders' => 1])
            ->where('funnel.status', 'ok')
            ->where('funnel.steps.1.event', 'order_paid')
            ->where('funnel.steps.1.identities', 25)
            ->where('retention.status', 'ok')
            ->where('retention.offsets', [7])
            ->where('retention.cohorts.0.week', '2026-11-02')
            ->where('retention.cohorts.0.size', 40)
            ->where('retention.cohorts.0.cells.0.rate', 0.25)
            ->where('endpoints.status', 'ok')
            ->where('endpoints.rows.0.endpoint', '/checkout'));
    }

    public function test_no_rows_is_an_empty_state_not_a_zero_chart(): void
    {
        Astrolab::fake()->fakeResult([]);

        $this->panels(fn (Page $page) => $page
            ->where('revenue.status', 'empty')
            ->where('funnel.status', 'empty')
            ->where('retention.status', 'empty')
            ->where('endpoints.status', 'empty'));
    }

    public function test_a_funnel_nobody_entered_is_empty(): void
    {
        Astrolab::fake()->fakeResult([])->fakeReport('checkout-funnel', [
            ['step' => 1, 'event' => 'product_viewed', 'identities' => 0, 'conversion_from_start' => null, 'conversion_from_previous' => null],
        ]);

        $this->panels(fn (Page $page) => $page->where('funnel.status', 'empty'));
    }

    public function test_engine_money_strings_are_decoded_and_formatted_without_floats(): void
    {
        StubTransport::install(fn (string $op, array $spec): array => ($spec['report'] ?? null) === 'daily_revenue'
            ? [
                'rows' => [['bucket' => '2026-12-01T00:00:00+02:00', 'revenue' => '900719925474099', 'orders' => 7]],
                'meta' => [
                    'columns' => [
                        ['name' => 'bucket', 'type' => 'timestamp'],
                        ['name' => 'revenue', 'type' => 'money', 'currency' => 'EGP', 'scale' => 2],
                        ['name' => 'orders', 'type' => 'i64'],
                    ],
                    'rows_scanned' => 7, 'skipped_lines' => 0, 'duration_ms' => 1,
                ],
            ]
            : ['rows' => [], 'meta' => ['columns' => [], 'rows_scanned' => 0, 'skipped_lines' => 0, 'duration_ms' => 1]]);

        $this->panels(fn (Page $page) => $page
            ->where('revenue.total.amount', '9,007,199,254,740.99'));
    }

    public function test_retention_shows_the_typed_first_seen_error(): void
    {
        StubTransport::install(function (string $op, array $spec): array {
            if (($spec['report'] ?? null) === 'weekly_retention') {
                throw new FirstSeenUnavailable('boom at /srv/secret/path', 'first_seen_unavailable');
            }

            return ['rows' => [], 'meta' => ['columns' => [], 'rows_scanned' => 0, 'skipped_lines' => 0, 'duration_ms' => 1]];
        });

        $this->panels(fn (Page $page) => $page
            ->where('retention.status', 'error')
            ->where('retention.error.code', 'first_seen_unavailable')
            ->where('retention.error.title', 'Retention is not available yet')
            ->where('revenue.status', 'empty'));
    }

    public function test_an_unreachable_engine_is_reported_per_panel_without_paths(): void
    {
        StubTransport::install(function (): array {
            throw new EngineUnavailable('No socket at /home/someone/secret.sock');
        });

        $response = $this->get('/astrolab');
        $response->assertInertia(fn (Page $page) => $page->loadDeferredProps(function (Page $loaded) {
            foreach (['revenue', 'funnel', 'retention', 'endpoints'] as $panel) {
                $loaded->where("$panel.status", 'error')->where("$panel.error.code", 'engine_unavailable');
            }
            $this->assertStringNotContainsString('secret', json_encode($loaded->toArray()['props']));
        }));
    }
}
