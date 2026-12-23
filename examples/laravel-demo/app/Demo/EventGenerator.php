<?php

namespace App\Demo;

use DateTimeImmutable;
use Generator;
use Random\Engine\Xoshiro256StarStar;
use Random\Randomizer;

/**
 * Made-up shop traffic. The same end date, day count and seed always give the same events.
 * `order_paid` carries only `amount` (integer piastres) and `city`.
 */
class EventGenerator
{
    private const CITIES = ['Cairo', 'Cairo', 'Cairo', 'Giza', 'Giza', 'Alexandria', 'Alexandria', 'Mansoura', 'Tanta', 'Aswan'];

    /**
     * @param  DateTimeImmutable  $until  Midnight UTC; events fall in the `$days` days before it.
     * @return Generator<int, array{string, array<string, mixed>}>
     */
    public function events(DateTimeImmutable $until, int $days, int $seed): Generator
    {
        $random = new Randomizer(new Xoshiro256StarStar($seed));
        $chance = fn (int $percent): bool => $random->getInt(1, 100) <= $percent;
        $start = $until->modify("-{$days} days");
        $customers = [];   // id => city

        for ($day = 0; $day < $days; $day++) {
            $midnight = $start->modify("+{$day} days");
            $friday = $midnight->format('N') === '5';

            $visitors = [];
            for ($i = $random->getInt(6, 14); $i > 0; $i--) {
                $id = 'cust_'.(count($customers) + 1);
                $customers[$id] = self::CITIES[$random->getInt(0, count(self::CITIES) - 1)];
                $visitors[] = [$id, true];
            }
            // Returning customers: slow growth and a Friday bump. Kept low so that most of them
            // visit only once or twice a month, or the funnel would hardly narrow.
            for ($i = $random->getInt(20, 35) + intdiv($day, 6) + ($friday ? 12 : 0); $i > 0; $i--) {
                $visitors[] = ['cust_'.$random->getInt(1, count($customers)), false];
            }

            foreach ($visitors as [$id, $isNew]) {
                $city = $customers[$id];
                // Leave an hour of headroom so a whole visit stays inside its day.
                $second = $random->getInt(0, 82_000);
                $at = function () use (&$second, $midnight, $random): string {
                    $second += $random->getInt(20, 600);

                    return $midnight->modify("+{$second} seconds")->format('Y-m-d\TH:i:s\Z');
                };

                if ($isNew) {
                    yield ['user_signed_up', ['ts' => $at(), 'user_id' => $id, 'city' => $city]];
                }
                yield ['product_viewed', ['ts' => $at(), 'user_id' => $id, 'city' => $city, 'product_id' => $random->getInt(1, 240)]];
                if (! $chance($isNew ? 55 : 40)) {
                    continue;
                }
                yield ['added_to_cart', ['ts' => $at(), 'user_id' => $id, 'city' => $city]];
                if (! $chance(62)) {
                    continue;
                }
                yield ['checkout_started', ['ts' => $at(), 'user_id' => $id, 'city' => $city]];
                if (! $chance(68)) {
                    continue;
                }
                // 75.00 to 2,500.00 EGP, leaning towards the cheaper end.
                $amount = 7_500 + min($random->getInt(0, 242_500), $random->getInt(0, 242_500));
                yield ['order_paid', ['ts' => $at(), 'user_id' => $id, 'city' => $city, 'amount' => $amount]];
            }
        }
    }
}
