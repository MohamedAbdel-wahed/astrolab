<?php
// A stand-in for `astrolab daemon`: one connection at a time, u32-BE length-prefixed JSON.
// usage: fake-daemon.php <socket> <log> <mode>   mode: ok | error | refuse | hangup | huge | slow
[, $socket, $log, $mode] = $argv;

$server = stream_socket_server('unix://'.$socket, $errno, $errstr);
if ($server === false) {
    fwrite(STDERR, "bind failed: $errstr\n");
    exit(1);
}

function read_exact($c, int $n): string
{
    $buf = '';
    while (strlen($buf) < $n) {
        $chunk = fread($c, $n - strlen($buf));
        if ($chunk === false || $chunk === '') {
            return $buf;
        }
        $buf .= $chunk;
    }

    return $buf;
}

while (($conn = @stream_socket_accept($server, 30)) !== false) {
    $header = read_exact($conn, 4);
    $length = strlen($header) === 4 ? unpack('N', $header)[1] : 0;
    $body = read_exact($conn, $length);
    $request = json_decode($body, true) ?? [];
    file_put_contents($log, json_encode(['declared' => $length, 'actual' => strlen($body), 'request' => $request])."\n", FILE_APPEND);

    $id = $request['id'] ?? '';
    $op = $request['op'] ?? '';

    if ($mode === 'hangup') {
        fclose($conn);
        continue;
    }
    if ($mode === 'slow') {
        usleep(1_300_000); // longer than a query timeout the test has lowered to one second
    }
    if ($mode === 'huge') {
        fwrite($conn, pack('N', 999_999_999));
        fclose($conn);
        continue;
    }

    if ($mode === 'refuse') {
        $payload = ['protocol_version' => 1, 'id' => $id, 'ok' => false, 'error' => [
            'code' => getenv('FAKE_ENGINE_ERROR') ?: 'invalid_request', 'message' => 'engine said no',
            'details' => ['reason' => getenv('FAKE_ENGINE_ERROR_REASON') ?: 'retention_mismatch'],
        ]];
    } elseif ($mode === 'error') {
        $payload = ['protocol_version' => 1, 'id' => $id, 'ok' => false, 'error' => [
            'code' => 'limit_exceeded', 'message' => 'query exceeded max_group_cardinality (100000)',
            'details' => ['limit' => 'max_group_cardinality', 'value' => 100000],
        ]];
    } elseif ($op === 'query' || $op === 'export') {
        $payload = ['protocol_version' => 1, 'id' => $id, 'ok' => true, 'result' => [
            'rows' => [['city' => 'Cairo', 'amount_sum' => '9007199254740993']],
            'meta' => [
                'spec_version' => '1.0',
                'columns' => [
                    ['name' => 'city', 'type' => 'string'],
                    ['name' => 'amount_sum', 'type' => 'money', 'currency' => 'EGP', 'scale' => 2],
                ],
                'rows_scanned' => 3, 'skipped_lines' => 0, 'duration_ms' => 7, 'cache_hit' => true,
                'effective_window' => ['from' => '2026-11-05T00:00:00Z', 'to' => '2026-12-04T09:30:00Z'],
                'tzdata_version' => '2026b', 'warnings' => [],
            ],
        ]];
    } else {
        $report = json_decode(getenv('FAKE_ENGINE_RESULT') ?: '{}');
        $payload = ['protocol_version' => 1, 'id' => $id, 'ok' => true, 'result' => $report];
    }

    $json = json_encode($payload);
    fwrite($conn, pack('N', strlen($json)).$json);
    fclose($conn);
}
