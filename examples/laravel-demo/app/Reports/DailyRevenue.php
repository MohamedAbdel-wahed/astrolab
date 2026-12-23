<?php

namespace App\Reports;

use Astrolab\Query;
use Astrolab\Report;

/** Paid order value and count per Cairo calendar day. `amount` is integer piastres. */
class DailyRevenue extends Report
{
    public function query(Query $q): Query
    {
        return $q->events('order_paid')
            ->sum('amount', 'revenue')
            ->count('orders')
            ->daily()
            ->timezone('Africa/Cairo');
    }
}
