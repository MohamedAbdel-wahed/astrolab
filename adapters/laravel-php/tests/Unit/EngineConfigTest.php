<?php

declare(strict_types=1);

use Astrolab\Exceptions\ConfigurationError;
use Astrolab\Support\EngineConfig;
use Astrolab\Support\Settings;
use Astrolab\Support\Toml;

/**
 * Every key the engine accepts, from `core/src/config.rs`. Each table there is
 * `#[serde(deny_unknown_fields)]`, so a key this adapter writes but the engine does not know
 * makes the engine refuse the WHOLE file. A map key chosen by the operator (a source name, a
 * money field, an allowlisted event, a table name) is normalised to `*`.
 */
const ENGINE_KEYS = [
    'engine.binary', 'engine.version', 'engine.sha256', 'engine.signature', 'engine.mode',
    'engine.socket', 'engine.connect_timeout_ms',
    'storage.root', 'storage.dir_mode', 'storage.file_mode', 'storage.export_dir',
    'storage.retention_days_raw', 'storage.retention_days_parquet', 'storage.retention_days_rollup',
    'limits.timeout_ms', 'limits.max_memory_mb', 'limits.max_rows_scanned', 'limits.max_result_rows',
    'limits.max_group_cardinality', 'limits.max_concurrent_queries', 'limits.max_spec_bytes',
    'limits.max_record_bytes', 'limits.max_distinct_states', 'limits.max_partitions_scanned',
    'limits.max_response_bytes',
    'ingest.flush', 'ingest.max_properties', 'ingest.max_value_bytes', 'ingest.max_event_bytes',
    'ingest.on_oversize', 'ingest.writer_id', 'ingest.allowlist', 'ingest.allowlist.*',
    'ingest.privacy.ip_strategy', 'ingest.privacy.hash_key_env', 'ingest.privacy.redact_emails',
    'ingest.privacy.redact_phones',
    'security.source', 'security.failed_logins.outcome_field', 'security.failed_logins.failed_value',
    'security.failed_logins.actor_field', 'security.failed_logins.window_mode',
    'reports.path', 'reports.auto_discover',
    'cache.store', 'cache.default_ttl', 'cache.key_prefix', 'cache.resolution',
    'dashboard.enabled', 'dashboard.path', 'dashboard.gate',
    'sources.*.kind', 'sources.*.queryable', 'sources.*.on_invalid_money',
    'sources.*.money.*.currency', 'sources.*.money.*.scale',
    'sources.*.parser', 'sources.*.log_format', 'sources.*.base_dir', 'sources.*.glob',
    'sources.*.timezone', 'sources.*.unmatched_endpoint', 'sources.*.endpoint_rules.match',
    'sources.*.field_map.ts', 'sources.*.field_map.level', 'sources.*.field_map.channel',
    'sources.*.field_map.message',
    'sources.*.dsn_env', 'sources.*.tables.*',
];

/** Dotted key paths of a config tree, with operator-chosen map keys normalised to `*`. */
function keyPaths(array $tree, string $prefix = '', array $wildcard = []): array
{
    $paths = [];
    foreach ($tree as $key => $value) {
        $name = in_array($prefix, $wildcard, true) ? '*' : (string) $key;
        $path = $prefix === '' ? $name : $prefix.'.'.$name;
        if (is_array($value) && ! array_is_list($value)) {
            $paths = [...$paths, ...keyPaths($value, $path, $wildcard)];

            continue;
        }
        if (is_array($value) && $value !== [] && is_array($value[0])) {
            foreach ($value as $item) {
                $paths = [...$paths, ...keyPaths($item, $path, $wildcard)];
            }

            continue;
        }
        $paths[] = $path;
    }

    return $paths;
}

function settings(array $overrides = []): Settings
{
    $config = [
        'engine' => [
            'binary' => 'storage/astrolab/bin/astrolab',
            'version' => '0.1.0',
            'sha256' => null,
            'signature' => null,
            'mode' => 'auto',
            'socket' => 'storage/astrolab/astrolab.sock',
            'connect_timeout_ms' => 250,
            'config' => 'storage/astrolab/astrolab.toml',
        ],
        'storage' => ['root' => 'storage/astrolab', 'dir_mode' => '0750', 'file_mode' => '0640', 'export_dir' => 'storage/astrolab/exports'],
        'limits' => ['timeout_ms' => 5_000],
        'ingest' => ['writer_id' => 'web-1', 'allowlist' => []],
        'sources' => [
            'events' => [
                'kind' => 'events',
                'queryable' => [],
                'on_invalid_money' => 'error',
                'money' => ['amount' => ['currency' => 'EGP', 'scale' => 2]],
            ],
            'nginx' => [
                'kind' => 'logs',
                'parser' => 'nginx_combined_request_time',
                'log_format' => '$remote_addr "$request" $status',
                'base_dir' => '/var/log/nginx',
                'glob' => 'access.log*',
                'timezone' => 'UTC',
                'unmatched_endpoint' => '(other)',
                'endpoint_rules' => [['match' => '/users/:id'], ['match' => '/orders/:id']],
            ],
            'app_log_json' => [
                'kind' => 'logs',
                'parser' => 'jsonl',
                'base_dir' => 'storage/logs',
                'glob' => 'app*.ndjson',
                'field_map' => ['ts' => 'time', 'level' => 'severity', 'channel' => 'logger', 'message' => 'msg'],
            ],
            'reporting' => [
                'kind' => 'database',
                'dsn_env' => 'ASTROLAB_REPORTING_DSN',
                'tables' => ['orders' => ['id', 'amount']],
            ],
        ],
        'security' => ['source' => null],
        // Adapter-only keys: the engine knows none of these.
        'reports' => ['path' => 'app/Reports', 'namespace' => 'App\\Reports', 'auto_discover' => true],
        'schedule' => ['enabled' => true, 'compact_at' => '03:00'],
        'queue' => ['connection' => null, 'queue' => null],
    ];

    return new Settings(array_replace_recursive($config, $overrides), '/srv/app');
}

it('writes only keys the engine accepts', function () {
    $wildcard = ['sources', 'sources.*.money', 'ingest.allowlist', 'sources.*.tables'];
    $paths = keyPaths(EngineConfig::tree(settings()), '', $wildcard);

    expect($paths)->not->toBeEmpty()
        ->and(array_values(array_diff(array_unique($paths), ENGINE_KEYS)))->toBe([]);
});

it('drops adapter-only configuration instead of handing it to the engine', function () {
    $toml = EngineConfig::render(settings());

    // reports.namespace, schedule and queue mean nothing to the engine, and deny_unknown_fields
    // would make it reject the entire file rather than ignore them.
    expect($toml)->not->toContain('namespace')
        ->and($toml)->not->toContain('compact_at')
        ->and($toml)->not->toContain('[schedule]')
        ->and($toml)->not->toContain('[queue]')
        ->and(array_keys(EngineConfig::tree(settings())))
        ->toBe(['engine', 'storage', 'limits', 'ingest', 'security', 'reports', 'cache', 'dashboard', 'sources']);
});

it('omits an unset option rather than writing an empty value', function () {
    $toml = EngineConfig::render(settings());

    // TOML has no null, and the engine spells "unset" as a missing key: `sha256 = ""` is a value
    // that fails validation, and `security.source = ""` would be looked up as a source name.
    expect($toml)->not->toContain('sha256')
        ->and($toml)->not->toContain('signature')
        ->and($toml)->not->toContain('source =');

    $set = EngineConfig::render(settings([
        'engine' => ['sha256' => str_repeat('a', 64)],
        'security' => ['source' => 'app_log'],
    ]));

    expect($set)->toContain('sha256 = "'.str_repeat('a', 64).'"')
        ->and($set)->toContain('source = "app_log"');
});

it('resolves every path against the application root, because the engine resolves against its own cwd', function () {
    $toml = EngineConfig::render(settings());

    expect($toml)->toContain('binary = "/srv/app/storage/astrolab/bin/astrolab"')
        ->and($toml)->toContain('socket = "/srv/app/storage/astrolab/astrolab.sock"')
        ->and($toml)->toContain('root = "/srv/app/storage/astrolab"')
        ->and($toml)->toContain('export_dir = "/srv/app/storage/astrolab/exports"')
        ->and($toml)->toContain('path = "/srv/app/app/Reports"')
        ->and($toml)->toContain('base_dir = "/srv/app/storage/logs"')
        // already absolute: left exactly as configured
        ->and($toml)->toContain('base_dir = "/var/log/nginx"');
});

it('writes money, endpoint rules and a field map in the engine\'s own shape', function () {
    $toml = EngineConfig::render(settings());

    expect($toml)->toContain("[sources.events.money.amount]\ncurrency = \"EGP\"\nscale = 2")
        ->and($toml)->toContain("[[sources.nginx.endpoint_rules]]\nmatch = \"/users/:id\"")
        ->and($toml)->toContain("[[sources.nginx.endpoint_rules]]\nmatch = \"/orders/:id\"")
        ->and($toml)->toContain('ts = "time"')
        ->and($toml)->toContain('queryable = []')
        ->and($toml)->toContain('tables')
        ->and($toml)->toContain('orders = ["id", "amount"]')
        // an empty allowlist is still written, so the engine never substitutes a default of its own
        ->and($toml)->toContain("[ingest.allowlist]\n\n[ingest.privacy]");
});

it('writes an allowlist and keeps every limit an exact integer', function () {
    $toml = EngineConfig::render(settings([
        'ingest' => ['allowlist' => ['order_paid' => ['amount', 'city']]],
        'limits' => ['max_rows_scanned' => 50_000_000],
    ]));

    expect($toml)->toContain("[ingest.allowlist]\norder_paid = [\"amount\", \"city\"]")
        ->and($toml)->toContain('max_rows_scanned = 50000000')
        ->and($toml)->not->toContain('5.0E+7');
});

it('refuses to write a float, and escapes a string instead of mangling it', function () {
    expect(fn () => Toml::encode(['limits' => ['timeout_ms' => 1.5]]))
        ->toThrow(ConfigurationError::class);

    expect(Toml::encode(['a' => ['b' => "say \"hi\"\n\ttab\x01"]]))
        ->toContain('b = "say \\"hi\\"\\n\\ttab\\u0001"');
});

it('passes a bad closed value through unchanged, for the engine to reject', function () {
    // Repairing it here would mean the engine ran with a setting the operator never wrote.
    expect(EngineConfig::render(settings(['ingest' => ['on_oversize' => 'throw']])))
        ->toContain('on_oversize = "throw"');
});

it('reads Laravel\'s own log in the application\'s time zone, unless the source names one', function () {
    $before = date_default_timezone_get();
    date_default_timezone_set('Africa/Cairo'); // as Laravel does with app.timezone
    $sources = [
        'app_log' => ['kind' => 'logs', 'parser' => 'laravel', 'base_dir' => 'storage/logs', 'glob' => '*.log'],
        'other' => ['kind' => 'logs', 'parser' => 'laravel', 'base_dir' => 'storage/logs', 'glob' => '*.log', 'timezone' => 'Asia/Tokyo'],
        'json' => ['kind' => 'logs', 'parser' => 'jsonl', 'base_dir' => 'storage/logs', 'glob' => '*.log'],
    ];
    try {
        $toml = \Astrolab\Support\EngineConfig::render(new \Astrolab\Support\Settings(['sources' => $sources] + (require dirname(__DIR__, 2).'/config/astrolab.php'), '/srv/app'));
    } finally {
        date_default_timezone_set($before);
    }

    expect(preg_match_all('/^timezone = "([^"]+)"/m', $toml, $zones))->toBe(3)
        ->and($zones[1])->toBe(['Africa/Cairo', 'Asia/Tokyo', 'UTC']);
});
