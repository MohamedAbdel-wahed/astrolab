<?php

declare(strict_types=1);

namespace Astrolab\Tests\Fixtures\Reports;

use Astrolab\Query;
use Astrolab\Report;

class DailyRevenue extends Report
{
    public function query(Query $q): Query
    {
        return $q->events('order_paid')->sum('amount')->groupBy('city')->daily();
    }
}
