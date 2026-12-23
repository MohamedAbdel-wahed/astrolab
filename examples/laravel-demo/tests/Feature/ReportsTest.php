<?php

namespace Tests\Feature;

use Astrolab\Facades\Astrolab;
use Tests\TestCase;

/** The specs the three reports hand to the engine. */
class ReportsTest extends TestCase
{
    public function test_daily_revenue_sums_paid_orders_by_cairo_day(): void
    {
        $spec = Astrolab::report('daily-revenue')->lastDays(30)->toSpec();

        $this->assertSame(['order_paid'], $spec['query']['events']);
        $this->assertSame(['last' => ['days' => 30], 'bucket' => 'day', 'timezone' => 'Africa/Cairo'], $spec['time']);
        $this->assertSame(
            [['as' => 'revenue', 'fn' => 'sum', 'field' => 'amount'], ['as' => 'orders', 'fn' => 'count']],
            $spec['query']['select'],
        );
    }

    public function test_checkout_funnel_follows_one_user_for_a_day(): void
    {
        $query = Astrolab::report('checkout-funnel')->lastDays(30)->toSpec()['query'];

        $this->assertSame(
            ['product_viewed', 'added_to_cart', 'checkout_started', 'order_paid'],
            array_column($query['steps'], 'event'),
        );
        $this->assertSame('user_id', $query['identity']);
        $this->assertSame(86400, $query['within_seconds']);
    }

    public function test_weekly_retention_uses_day_offsets_so_the_engine_accepts_it(): void
    {
        // The engine refuses week offsets (analysis_unsupported) before it looks for first_seen.
        $query = Astrolab::report('weekly-retention')->lastDays(90)->toSpec()['query'];

        $this->assertSame('day', $query['offset_unit']);
        $this->assertSame([7, 14, 21, 28], $query['offsets']);
        $this->assertSame('week', $query['cohort_bucket']);
        $this->assertSame('user_signed_up', $query['cohort_event']);
        $this->assertSame('order_paid', $query['return_event']);
    }
}
