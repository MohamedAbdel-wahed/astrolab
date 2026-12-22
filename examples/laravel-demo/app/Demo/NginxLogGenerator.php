<?php

namespace App\Demo;

use DateTimeImmutable;
use Generator;
use Random\Engine\Xoshiro256StarStar;
use Random\Randomizer;

/**
 * Made-up access-log lines in the `log_format` set in config/astrolab.php
 * (nginx combined plus $request_time), oldest first. Deterministic like EventGenerator.
 */
class NginxLogGenerator
{
    /** method, path (`%d` is an id), share of traffic, typical milliseconds */
    private const ROUTES = [
        ['GET', '/', 22, 60],
        ['GET', '/products', 16, 140],
        ['GET', '/products/%d', 30, 110],
        ['GET', '/search?q=shoes&page=%d', 9, 620],
        ['GET', '/cart', 8, 90],
        ['POST', '/checkout', 4, 850],
        ['GET', '/orders/%d', 4, 180],
        ['GET', '/account', 3, 130],
        ['POST', '/api/payments/callback', 2, 1_300],
        ['GET', '/build/app.js', 12, 8],
    ];

    /** @return Generator<int, string> */
    public function lines(DateTimeImmutable $until, int $days, int $seed): Generator
    {
        $random = new Randomizer(new Xoshiro256StarStar($seed));
        $share = array_sum(array_column(self::ROUTES, 2));
        $start = $until->modify("-{$days} days");

        for ($day = 0; $day < $days; $day++) {
            $midnight = $start->modify("+{$day} days");
            $seconds = [];
            for ($i = $random->getInt(1_200, 1_800); $i > 0; $i--) {
                $seconds[] = $random->getInt(0, 86_399);
            }
            sort($seconds);

            foreach ($seconds as $second) {
                $pick = $random->getInt(1, $share);
                foreach (self::ROUTES as [$method, $path, $weight, $millis]) {
                    if (($pick -= $weight) <= 0) {
                        break;
                    }
                }
                // Mostly near the typical time, with an occasional slow tail.
                $took = intdiv($millis * $random->getInt(60, 150), 100) * ($random->getInt(1, 40) === 1 ? 4 : 1);
                $status = $random->getInt(1, 200) === 1 ? 500 : ($random->getInt(1, 50) === 1 ? 404 : 200);

                yield sprintf(
                    '203.0.113.%d - - [%s +0000] "%s %s HTTP/1.1" %d %d "-" "Mozilla/5.0 (demo)" %d.%03d',
                    $random->getInt(1, 254),
                    $midnight->modify("+{$second} seconds")->format('d/M/Y:H:i:s'),
                    $method,
                    str_replace('%d', (string) $random->getInt(1, 500), $path),
                    $status,
                    $random->getInt(200, 40_000),
                    intdiv($took, 1000),
                    $took % 1000,
                );
            }
        }
    }
}
