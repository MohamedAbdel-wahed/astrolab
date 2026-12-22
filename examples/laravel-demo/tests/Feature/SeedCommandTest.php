<?php

namespace Tests\Feature;

use Astrolab\Exceptions\EngineUnavailable;
use Astrolab\Facades\Astrolab;
use Tests\StubTransport;
use Tests\TestCase;

class SeedCommandTest extends TestCase
{
    private string $root;

    protected function setUp(): void
    {
        parent::setUp();
        // Never look at (or depend on) the events a developer has seeded by hand.
        $this->root = sys_get_temp_dir().'/astrolab-demo-'.bin2hex(random_bytes(6));
        config(['astrolab.storage.root' => $this->root]);
    }

    /** @return list<array<string, mixed>> */
    private function seeded(array $options): array
    {
        $fake = Astrolab::fake();
        $this->artisan('demo:seed', $options)->assertSuccessful();

        return $fake->tracked()->all();
    }

    public function test_it_is_deterministic_for_a_given_end_date_and_seed(): void
    {
        $first = $this->seeded(['--days' => 5, '--until' => '2026-12-01']);

        $this->assertNotEmpty($first);
        $this->assertSame($first, $this->seeded(['--days' => 5, '--until' => '2026-12-01']));
        $this->assertNotSame($first, $this->seeded(['--days' => 5, '--until' => '2026-12-01', '--seed' => 2]));
    }

    public function test_events_are_in_the_form_the_engine_accepts(): void
    {
        $events = $this->seeded(['--days' => 90, '--until' => '2026-12-01']);
        $days = [];

        foreach ($events as $event) {
            $this->assertMatchesRegularExpression('/^cust_\d+$/', $event['user_id']);
            // An empty property map encodes as [] which the engine rejects.
            $this->assertNotEmpty($event['properties']);
            $days[substr($event['ts'], 0, 10)] = true;

            if ($event['event'] === 'order_paid') {
                $this->assertIsInt($event['properties']['amount']);
                $this->assertGreaterThan(0, $event['properties']['amount']);
                // The engine's default allowlist keeps only these on order_paid.
                $this->assertSame([], array_diff(array_keys($event['properties']), ['amount', 'city']));
            } else {
                $this->assertArrayNotHasKey('amount', $event['properties']);
            }
        }

        $this->assertCount(90, $days);
        $this->assertSame('2026-09-02', min(array_keys($days)));
        $this->assertSame('2026-11-30', max(array_keys($days)));
    }

    public function test_every_funnel_step_and_signup_is_present_and_the_funnel_narrows(): void
    {
        $counts = array_count_values(array_column($this->seeded(['--days' => 30, '--until' => '2026-12-01']), 'event'));

        $this->assertGreaterThan($counts['added_to_cart'], $counts['product_viewed']);
        $this->assertGreaterThan($counts['checkout_started'], $counts['added_to_cart']);
        $this->assertGreaterThan($counts['order_paid'], $counts['checkout_started']);
        $this->assertGreaterThan(0, $counts['user_signed_up']);
    }

    public function test_it_sends_every_event_and_reports_the_totals(): void
    {
        $stub = StubTransport::install(fn (): array => []);
        $this->artisan('demo:seed', ['--days' => 2, '--until' => '2026-12-01'])->assertSuccessful();

        $events = array_merge(...array_map(fn (array $call): array => $call[1]['events'], $stub->sent));
        $revenue = array_sum(array_map(fn (array $e): int => $e['properties']['amount'] ?? 0, $events));
        $this->assertSame(['ingest'], array_values(array_unique(array_column($stub->sent, 0))));

        Astrolab::fake();
        $this->artisan('demo:seed', ['--days' => 2, '--until' => '2026-12-01'])
            ->expectsOutputToContain(sprintf('Revenue: EGP %d.%02d', intdiv($revenue, 100), $revenue % 100))
            ->assertSuccessful();
    }

    public function test_it_fails_loudly_when_the_engine_does_not_take_the_events(): void
    {
        StubTransport::install(function (): array {
            throw new EngineUnavailable('missing binary');
        });

        $this->artisan('demo:seed', ['--days' => 2, '--until' => '2026-12-01'])
            ->expectsOutputToContain('were not stored')
            ->assertFailed();
    }

    public function test_it_will_not_double_the_totals_by_seeding_twice(): void
    {
        mkdir($this->root.'/events', 0700, true);
        $fake = Astrolab::fake();

        try {
            $this->artisan('demo:seed', ['--days' => 1])->expectsOutputToContain('already stored')->assertFailed();
            $fake->assertNothingTracked();
            $this->artisan('demo:seed', ['--days' => 1, '--force' => true])->assertSuccessful();
        } finally {
            rmdir($this->root.'/events');
            rmdir($this->root);
        }
    }

    public function test_it_refuses_nonsense_options(): void
    {
        Astrolab::fake();

        $this->artisan('demo:seed', ['--days' => 0])->assertFailed();
        $this->artisan('demo:seed', ['--until' => 'next tuesday'])->assertFailed();
    }
}
