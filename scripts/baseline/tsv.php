<?php
// NDJSON events (as `generate events` writes them) into the tab-separated file LOAD DATA reads.
declare(strict_types=1);

[, $from, $to] = $argv;
$in = fopen($from, 'rb') ?: exit(1);
$out = fopen($to, 'wb') ?: exit(1);
$rows = 0;
while (($line = fgets($in)) !== false) {
    $e = json_decode($line, false, 8, JSON_THROW_ON_ERROR);
    // "2026-11-20T00:00:00.123Z" (the generator is always UTC) to "2026-11-20 00:00:00.123".
    $ts = substr(str_replace('T', ' ', $e->ts), 0, -1);
    fwrite($out, $ts."\t".$e->event."\t".$e->user_id."\t".($e->product_id ?? '\N')."\t"
        .$e->city."\t".($e->amount ?? '\N')."\n");
    $rows++;
}
fclose($out) || exit(1);
echo $rows, "\n";
