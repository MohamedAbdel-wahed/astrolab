<?php
// The slowest endpoints of an access log in plain PHP: one pass with fgets, p95 by sorting.
// Line format, endpoint rules and skipped lines follow the engine's nginx parser.
declare(strict_types=1);

$start = hrtime(true);
$in = fopen($argv[1], 'rb') ?: exit(1);
$format = '~^(\S+) - (\S+) \[\d\d/\w{3}/\d{4}:\d\d:\d\d:\d\d [+-]\d{4}\] "[A-Z]+ (\S+) HTTP/[^"]*" \d+ (?:\d+|-) "[^"]*" "[^"]*" (\d+(?:\.\d+)?)$~';
$times = [];
$lines = $skipped = 0;
while (($line = fgets($in)) !== false) {
    $lines++;
    if (! preg_match($format, rtrim($line, "\r\n"), $m)) {
        $skipped++;
        continue;
    }
    $path = explode('?', $m[3], 2)[0];
    $endpoint = match (true) {
        (bool) preg_match('~^/users/[^/]+$~', $path) => '/users/:id',
        (bool) preg_match('~^/orders/[^/]+/items/[^/]+$~', $path) => '/orders/:id/items/:item_id',
        default => '(other)',
    };
    $times[$endpoint][] = (float) $m[4];
}
$rows = [];
foreach ($times as $endpoint => &$values) {
    sort($values, SORT_NUMERIC);
    $h = (count($values) - 1) * 0.95;
    $i = (int) floor($h);
    $f = $h - $i;
    $p95 = $f > 0 ? $values[$i] + $f * ($values[$i + 1] - $values[$i]) : $values[$i];
    $rows[] = [$endpoint, $p95, count($values)];
}
unset($values);
usort($rows, fn ($a, $b) => $b[1] <=> $a[1]);
$seconds = (hrtime(true) - $start) / 1e9;
echo json_encode(['seconds' => $seconds, 'lines' => $lines, 'skipped' => $skipped, 'rows' => $rows,
    'php_peak_mb' => memory_get_peak_usage(true) / 1e6]), "\n";
