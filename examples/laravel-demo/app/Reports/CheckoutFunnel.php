<?php

namespace App\Reports;

use Astrolab\Query;
use Astrolab\Report;

/** How many customers get from a product page to a paid order within a day. */
class CheckoutFunnel extends Report
{
    public function query(Query $q): Query
    {
        return Query::funnel(['product_viewed', 'added_to_cart', 'checkout_started', 'order_paid'])
            ->identity('user_id')
            ->within('1 day');
    }
}
