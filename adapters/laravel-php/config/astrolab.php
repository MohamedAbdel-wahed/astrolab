<?php

/*
 * Astrolab configuration. Mirrors docs/configuration.md key for key; the engine itself reads the
 * same keys from astrolab.toml. Config is the ONLY place a path, a credential, a limit or an
 * allowlist is named: a caller can influence none of it. Every default is the secure default.
 *
 * Relative paths resolve against base_path().
 */

return [

    // ─── On or off ──────────────────────────────────────────────────────────────────────────
    // Off: track() records nothing, there is no dashboard and nothing is scheduled. Reports that
    // the application asks for still answer from what is stored.
    'enabled' => env('ASTROLAB_ENABLED', true),

    // ─── Engine binary ──────────────────────────────────────────────────────────────────────
    'engine' => [
        'binary' => env('ASTROLAB_BINARY', 'storage/astrolab/bin/astrolab'),
        'version' => env('ASTROLAB_ENGINE_VERSION', '0.3.0'),   // pinned; never "latest"
        'sha256' => env('ASTROLAB_BINARY_SHA256'),              // verified by `astrolab:doctor`
        'signature' => env('ASTROLAB_BINARY_SIGNATURE'),        // cosign or minisign
        // auto   = daemon if reachable, else the CLI (the fallback is reported in meta)
        // daemon = socket only; cli = child process only. Never silently neither.
        'mode' => env('ASTROLAB_MODE', 'auto'),
        'socket' => env('ASTROLAB_SOCKET', 'storage/astrolab/astrolab.sock'),
        'connect_timeout_ms' => 250,
        'maintenance_timeout_ms' => 3_600_000, // wait for compact, aggregate and prune; queries use limits.timeout_ms
        // The engine's own config file, written from THIS file by `astrolab:install` and passed
        // to the binary as `--config`. Without it the engine would search its working directory,
        // which for a web request is the document root, and fall back to its built-in defaults:
        // two different sets of limits for the same application.
        'config' => 'storage/astrolab/astrolab.toml',
    ],

    // ─── Storage ────────────────────────────────────────────────────────────────────────────
    'storage' => [
        'root' => 'storage/app/astrolab',        // doctor FAILS if this resolves under a web-served root
        'dir_mode' => '0750',
        'file_mode' => '0640',
        'export_dir' => 'storage/app/astrolab/exports',
        'retention_days_raw' => 14,
        'retention_days_parquet' => 400,
        'retention_days_rollup' => 1100,
    ],

    // ─── Resource limits (the authority; a caller may only lower these) ─────────────────────
    'limits' => [
        'timeout_ms' => 5_000,
        'max_memory_mb' => 1_024,
        'max_rows_scanned' => 50_000_000,
        'max_result_rows' => 10_000,
        'max_group_cardinality' => 100_000,
        'max_concurrent_queries' => 4,
        'max_spec_bytes' => 262_144,
        'max_record_bytes' => 1_048_576,
        'max_distinct_states' => 10_000_000,
        'max_partitions_scanned' => 5_000,
        'max_response_bytes' => 8_388_608,
    ],

    // ─── Ingest ─────────────────────────────────────────────────────────────────────────────
    'ingest' => [
        'flush' => 'request_end',            // terminable middleware, queue job events, process exit
        'max_properties' => 64,
        'max_value_bytes' => 1_024,
        'max_event_bytes' => 8_192,
        'on_oversize' => 'truncate_and_warn', // never "throw": analytics must not break the application
        'writer_id' => env('ASTROLAB_WRITER_ID', 'web-1'),

        // Optional per-event property allowlist. Omit an event name to allow any property.
        // Enforced by the core, not here.
        'allowlist' => [
            // 'user_registered' => ['plan', 'user_id'],
        ],

        'privacy' => [
            'ip_strategy' => 'truncate',      // redact | truncate | hash
            'hash_key_env' => 'ASTROLAB_HASH_KEY',
            'redact_emails' => true,
            'redact_phones' => true,
        ],
    ],

    // ─── Sources: named, path-resolved here and nowhere else ────────────────────────────────
    'sources' => [
        'events' => [
            'kind' => 'events',
            'queryable' => [],                // empty = any property; non-empty = strict allowlist
            'on_invalid_money' => 'error',    // error | skip_record | null
            // If you record money, name the field and its currency here and NOWHERE else. Its values
            // are then ALWAYS integer minor units: 45075 = 450.75. track() refuses a float for them.
            'money' => [
                // 'amount' => ['currency' => 'USD', 'scale' => 2],
            ],
        ],

        // nginx's access log, for reports; the log pages do not list it. Remove the // where this application can read it. It is off because the
        // directory is not the application's, and astrolab:doctor fails on a source it cannot read.
        // 'nginx' => [
        //     'kind' => 'logs',
        //     'parser' => 'nginx_combined_request_time',
        //     'log_format' => '$remote_addr - $remote_user [$time_local] "$request" $status $body_bytes_sent "$http_referer" "$http_user_agent" $request_time',
        //     'base_dir' => '/var/log/nginx',
        //     'glob' => 'access.log*',
        //     'timezone' => 'UTC',
        //     'unmatched_endpoint' => '(other)', // or "path" to keep the raw path
        //     'endpoint_rules' => [
        //         // path templates, NOT regexes
        //         ['match' => '/users/:id'],
        //         ['match' => '/orders/:id/items/:item_id'],
        //     ],
        // ],

        // nginx's error log. `php artisan astrolab:nginx` finds and adds it; write it out here only to change more.
        // 'nginx_error' => [
        //     'kind' => 'logs',
        //     'parser' => 'nginx_error',
        //     'base_dir' => '/var/log/nginx',
        //     'glob' => 'error.log*',
        //     'timezone' => 'UTC', // of the server: nginx writes its times without one
        // ],

        'app_log' => [                        // Laravel's own log format
            'kind' => 'logs',
            'parser' => 'laravel',
            'base_dir' => 'storage/logs',
            'glob' => 'laravel*.log*',        // the live file, daily and rotated ones; not .gz
            // 'timezone' => 'Africa/Cairo',  // of the times in the file; app.timezone if not set
        ],
    ],

    // ─── security() presets: without these, security() has no defined meaning ───────────────
    'security' => [
        'source' => env('ASTROLAB_SECURITY_SOURCE'),   // unset => security_not_configured (never a guess)
        'failed_logins' => [
            'outcome_field' => 'outcome',
            'failed_value' => 'failed',
            'actor_field' => 'remote_addr',
            'window_mode' => 'sliding',
        ],
    ],

    // ─── Reports and cache ──────────────────────────────────────────────────────────────────
    'reports' => [
        'path' => 'app/Reports',
        'namespace' => 'App\\Reports',        // used by astrolab:make-report
        'auto_discover' => true,
    ],

    'cache' => [
        'store' => 'default',                 // the host framework's cache; holds the report map
        'default_ttl' => 0,                   // 0 = no engine-side caching unless cached(n) asks
        'key_prefix' => 'astrolab',
        'resolution' => 60,                   // engine: floors a relative window's `to` (A8)
    ],

    // ─── Scheduler and queue ────────────────────────────────────────────────────────────────
    'schedule' => [
        // Off by default. When on: compact daily at compact_at, then prune daily at prune_at. Prune
        // DELETES data past storage.retention_days_*: check with `astrolab:prune --dry-run` first.
        'enabled' => env('ASTROLAB_SCHEDULE', false),
        'compact_at' => '03:00',
        'prune_at' => '04:00',
    ],

    'queue' => [
        'connection' => null,                 // for ExportReport jobs; null = the default
        'queue' => null,
    ],

    // ─── Dashboard ──────────────────────────────────────────────────────────────────────────
    // Open to everyone only where APP_ENV is `local`. Anywhere else it takes the password that
    // `php artisan astrolab:password` sets, or to be logged in to your application as somebody whom
    // app/Providers/AstrolabServiceProvider.php names. Until there is one of the two: nobody.
    'dashboard' => [
        'enabled' => env('ASTROLAB_DASHBOARD_ENABLED', true),
        // The log pages show what the log files hold. Secrets are hidden by pattern; some may remain.
        'logs' => env('ASTROLAB_LOGS_ENABLED', true),
        'path' => env('ASTROLAB_DASHBOARD_PATH', 'astrolab'),
        'domain' => env('ASTROLAB_DASHBOARD_DOMAIN'),
        'middleware' => ['web'],
        'gate' => 'viewAstrolab',
        'password' => env('ASTROLAB_PASSWORD'),           // a hash; set by `astrolab:password`
        'timezone' => env('ASTROLAB_DASHBOARD_TIMEZONE'), // null = app.timezone
        // nginx's error log on the log pages: why a request failed before it reached Laravel. Set by `astrolab:nginx`.
        'nginx_log' => env('ASTROLAB_NGINX_LOG'),
        // Of the server: nginx writes its times without a zone.
        'nginx_timezone' => env('ASTROLAB_NGINX_TIMEZONE'),
    ],
];
