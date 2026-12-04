<?php

declare(strict_types=1);

namespace Astrolab\Tests\Fixtures\Reports;

use Astrolab\Query;
use Astrolab\Report;

class Checkout extends Report
{
    public function query(Query $q): Query
    {
        return Query::funnel(['product_viewed', 'added_to_cart', 'order_paid'])->identity('user_id')->within('1 day');
    }
}
