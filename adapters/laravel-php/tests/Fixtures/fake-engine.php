#!/usr/bin/env php
<?php
// A stand-in for the `astrolab` binary, driven by environment variables. Test double only.
$args = array_slice($argv, 1);
// Only subcommands that take a payload read stdin; `daemon` and friends must not block on it.
$stdin = in_array($args[0] ?? '', ['query', 'ingest'], true) ? stream_get_contents(STDIN) : '';

if (($log = getenv('FAKE_ENGINE_LOG')) !== false && $log !== '') {
    file_put_contents($log, json_encode(['argv' => $args, 'stdin' => $stdin])."\n", FILE_APPEND);
}

if (($sleep = getenv('FAKE_ENGINE_SLEEP')) !== false && $sleep !== '') {
    usleep((int) ((float) $sleep * 1_000_000));
}

if (($code = getenv('FAKE_ENGINE_ERROR')) !== false && $code !== '') {
    echo json_encode(['ok' => false, 'error' => [
        'code' => $code, 'message' => 'engine said no',
        'details' => ['limit' => 'max_group_cardinality', 'value' => 100000, 'source' => 'nginx', 'file' => 'access.log.3', 'reason' => 'symlink', 'field' => 'amount'],
    ]]);
    exit(1);
}

switch ($args[0] ?? '') {
    case 'version':
        echo json_encode(['version' => getenv('FAKE_ENGINE_VERSION') ?: '0.1.0']);
        break;
    case 'query':
        echo json_encode([
            'rows' => [['city' => 'Cairo', 'amount_sum' => '9007199254740993']],
            'meta' => [
                'spec_version' => '1.0',
                'columns' => [
                    ['name' => 'city', 'type' => 'string'],
                    ['name' => 'amount_sum', 'type' => 'money', 'currency' => 'EGP', 'scale' => 2],
                ],
                'rows_scanned' => 3, 'skipped_lines' => 0, 'duration_ms' => 7, 'cache_hit' => false,
                'effective_window' => ['from' => '2026-11-05T00:00:00Z', 'to' => '2026-12-04T09:30:00Z'],
                'tzdata_version' => '2026b', 'warnings' => [],
            ],
            'echo_bytes' => strlen($stdin),
        ]);
        break;
    case 'ingest':
        echo json_encode(['accepted' => substr_count($stdin, "\n"), 'padding' => str_repeat('x', 150_000)]);
        break;
    case 'doctor':
        echo "containment: openat2\n";
        break;
    case 'daemon':
        usleep(50_000);
        break;
    case 'compact':
    case 'aggregate':
    case 'prune':
        echo json_encode(['done' => $args[0]]);
        break;
    default:
        fwrite(STDERR, 'unknown');
        exit(2);
}
