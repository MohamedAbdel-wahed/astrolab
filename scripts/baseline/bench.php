<?php
// Daily revenue per city from MySQL, two ways. Times from before the connection to the last row.
//   group   GROUP BY in SQL
//   stream  the matching rows, unbuffered, summed in PHP
declare(strict_types=1);

[, $mode, $from, $to] = $argv;
$start = hrtime(true);
$db = new PDO('mysql:unix_socket=/var/run/mysqld/mysqld.sock;dbname=bench;charset=utf8mb4', 'root', '', [
    PDO::ATTR_ERRMODE => PDO::ERRMODE_EXCEPTION,
    PDO::ATTR_EMULATE_PREPARES => false,
]);
$where = 'WHERE event = ? AND ts >= ? AND ts < ?';
$rows = [];
if ($mode === 'group') {
    $q = $db->prepare("SELECT DATE(ts) d, city, SUM(amount) FROM events $where GROUP BY d, city ORDER BY d, city");
    $q->execute(['order_paid', $from, $to]);
    while ($row = $q->fetch(PDO::FETCH_NUM)) {
        $rows[] = [$row[0], $row[1], (string) $row[2]];
    }
} else {
    $db->setAttribute(Pdo\Mysql::ATTR_USE_BUFFERED_QUERY, false);
    $q = $db->prepare("SELECT ts, city, amount FROM events $where");
    $q->execute(['order_paid', $from, $to]);
    $sums = [];
    while ($row = $q->fetch(PDO::FETCH_NUM)) {
        $day = substr($row[0], 0, 10);
        $sums[$day][$row[1]] = ($sums[$day][$row[1]] ?? 0) + (int) $row[2];
    }
    ksort($sums);
    foreach ($sums as $day => $cities) {
        ksort($cities);
        foreach ($cities as $city => $sum) {
            $rows[] = [$day, $city, (string) $sum];
        }
    }
}
$seconds = (hrtime(true) - $start) / 1e9;
echo json_encode(['seconds' => $seconds, 'rows' => $rows,
    'php_peak_mb' => memory_get_peak_usage(true) / 1e6]), "\n";
