<?php

namespace App\Reports;

use Astrolab\Query;
use Astrolab\Report;

/**
 * Weekly sign-up cohorts that pay again 7, 14, 21 and 28 days later.
 * The offsets are days: the engine does not support week offsets.
 */
class WeeklyRetention extends Report
{
    public function query(Query $q): Query
    {
        return Query::retention('user_signed_up')
            ->returnEvent('order_paid')
            ->identity('user_id')
            ->weekly()
            ->days([7, 14, 21, 28])
            ->timezone('Africa/Cairo');
    }
}
