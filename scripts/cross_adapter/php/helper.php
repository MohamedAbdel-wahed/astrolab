<?php

/*
 * Drives the Laravel PHP adapter through its public API, inside a real (testbench) application so
 * that the service provider does the wiring. Used by cross_adapter.sh and daemon_kill.sh.
 *
 *   helper.php spec|run <case>      one JSON line: the spec, or {rows, meta} or {error}
 *   helper.php dk-query             the daemon_kill query
 *   helper.php dk-ingest <marker>   track() one batch and flush() it
 *
 * Settings come from CA_* environment variables only.
 */

declare(strict_types=1);

use Astrolab\AstrolabServiceProvider;
use Astrolab\Exceptions\AstrolabException;
use Astrolab\Query;
use Psr\Log\AbstractLogger;
use Psr\Log\LoggerInterface;

require dirname(__DIR__, 3).'/adapters/laravel-php/vendor/autoload.php';

final class Recorder extends AbstractLogger
{
    public array $lines = [];

    public function log($level, Stringable|string $message, array $context = []): void
    {
        $this->lines[] = $message.' '.json_encode($context);
    }
}

function env_or(string $name, string $default): string
{
    $value = getenv($name);

    return $value === false || $value === '' ? $default : $value;
}

function emit(array $value): void
{
    echo json_encode($value, JSON_THROW_ON_ERROR | JSON_UNESCAPED_SLASHES | JSON_PRESERVE_ZERO_FRACTION), "\n";
}

$app = (new Orchestra\Testbench\Foundation\Application(Orchestra\Testbench\default_skeleton_path()))->createApplication();
$app->register(AstrolabServiceProvider::class);
$recorder = new Recorder;
$app->instance(LoggerInterface::class, $recorder);
$config = $app['config'];
$config->set('astrolab.engine.binary', env_or('CA_BINARY', '/nonexistent/astrolab'));
$config->set('astrolab.engine.socket', env_or('CA_SOCKET', '/nonexistent/astrolab.sock'));
$config->set('astrolab.engine.config', env_or('CA_CONFIG', '/nonexistent/astrolab.toml'));
$config->set('astrolab.engine.mode', env_or('CA_MODE', 'cli'));
$config->set('astrolab.limits.timeout_ms', 60_000);
$config->set('astrolab.security.source', env_or('CA_SECURITY', '') ?: null);
$config->set('astrolab.sources.auth', ['kind' => 'logs']);

const DEC_FROM = '2026-12-03T00:00:00Z';
const DEC_TO = '2026-12-04T00:00:00Z';
const MONTH_FROM = '2026-11-04T00:00:00Z';
const MONTH_TO = '2026-12-04T00:00:00Z';

function daily_revenue($client): Query
{
    return $client->events('order_paid')->sum('amount')->groupBy('city')->daily();
}

/** The builder chain for every case. */
function build($client, string $case): Query
{
    $attempt = fn (array $steps) => $client->funnel($steps)->identity('user_id')->within('1 hour')
        ->between('2026-11-10T00:00:00Z', '2026-11-11T00:00:00Z');
    $hits = fn (string $zone, int $days) => $client->events('hit')->count('n')->daily()->timezone($zone)->lastDays($days);
    $logins = fn () => $client->events('login_failed')->count('failures')->groupBy('remote_addr')
        ->threshold(20)->perMinutes(10)->between('2026-12-03T00:00:00Z', '2026-12-03T01:00:00Z');
    $all = fn () => $client->events()->between('2026-01-01T00:00:00Z', '2027-01-01T00:00:00Z');

    return match ($case) {
        // spec/v1/examples
        'adhoc-distinct-monthly' => $client->events()->where('city', 'Cairo')->countDistinct('user_id')
            ->between('2026-01-01T00:00:00Z', '2027-01-01T00:00:00Z')->monthly(),
        'daily-revenue' => daily_revenue($client)->named('daily-revenue')->between(MONTH_FROM, MONTH_TO),
        'export-revenue-csv' => build($client, 'daily-revenue')->cached(600)->exportAs('revenue.csv'),
        'funnel-checkout' => $client->funnel(['product_viewed', 'added_to_cart', 'order_paid'])
            ->identity('user_id')->within('1 day')->between(MONTH_FROM, MONTH_TO),
        'nginx-error-rate' => $client->logs('nginx')->named('nginx_error_rate')->errorRate()->byEndpoint()
            ->between(DEC_FROM, DEC_TO)->bucket('none'),
        'nginx-slowest-endpoints' => $client->logs('nginx')->slowestEndpoints(10)->between(DEC_FROM, DEC_TO),
        'retention-signup' => $client->retention('user_signed_up')->identity('user_id')->weekly()->days([1, 7, 30])
            ->between('2026-06-01T00:00:00Z', MONTH_TO),
        'security-failed-logins' => $client->security()->failedLogins()->threshold(20)->perMinutes(10)
            ->orderBy('peak', 'desc')->between(DEC_FROM, DEC_TO),

        // spec/conformance fixtures
        'agg-daily-revenue-by-city' => daily_revenue($client)->named('daily_revenue')
            ->between(MONTH_FROM, '2026-11-07T00:00:00Z')->orderBy('bucket')->orderBy('city'),
        'nginx-p95-slowest' => $client->logs('nginx')->quantile('request_time', 0.95, 'p95_request_time')
            ->count('requests')->groupBy('path', 'endpoint')->orderBy('p95_request_time', 'desc')->limit(10)
            ->between(DEC_FROM, DEC_TO),
        'funnel-three-step' => $client->funnel(['product_viewed', 'added_to_cart', 'order_paid'])
            ->identity('user_id')->within('1 day')->between('2026-11-10T00:00:00Z', '2026-11-12T00:00:00Z'),
        'funnel-abandon-then-convert' => $attempt(['product_viewed', 'added_to_cart', 'order_paid']),
        'funnel-duplicate-step-one-event', 'funnel-duplicate-step-two-events' => $attempt(['x', 'x']),
        'funnel-equal-timestamps' => $attempt(['a', 'b']),
        'relative-window-africa-cairo' => $hits('Africa/Cairo', 3),
        'relative-window-dst-spring-forward' => $hits('America/New_York', 7),
        'threshold-sliding-evasion' => $logins()->sliding(),
        'threshold-tumbling-misses-evasion' => $logins()->tumbling(),

        'retention-first-ever' => $client->retention('signup')->returnEvent('login')->identity('user_id')->daily()
            ->days([1, 3])->where('plan', 'pro')->between('2026-11-02T00:00:00Z', '2026-11-05T00:00:00Z'),
        'retention-censored' => $client->retention('session_start')->identity('user_id')->weekly()->days([0, 1, 7])
            ->between('2026-11-02T00:00:00Z', '2026-11-10T00:00:00Z'),
        'retention-dst-cairo' => $client->retention('signup')->returnEvent('login')->identity('user_id')->daily()
            ->days([1])->timezone('Africa/Cairo')->between('2026-10-27T21:00:00Z', '2026-10-29T22:00:00Z'),

        // exact money beyond 2^53, from the script's own input
        'money-beyond-2-53' => $all()->events('order_paid')->sum('amount')->min('amount')->max('amount')
            ->groupBy('city')->orderBy('city'),

        // failing queries
        'error-source-unknown' => $client->logs('nope')->count('n')->between(DEC_FROM, DEC_TO),
        'error-field-not-allowed' => $all()->count('n')->groupBy('user_id'),
        'error-security-not-configured' => $client->security()->failedLogins()->threshold(20)->perMinutes(10)
            ->between(DEC_FROM, DEC_TO),
        'error-limit-exceeded' => $all()->count('n'),
        'error-money-not-minor-units', 'error-arithmetic-overflow' => $all()->sum('amount'),
        'error-bad-timezone' => $all()->count('n')->daily()->timezone('Mars/Olympus'),

        // daemon_kill.sh
        'dk' => $client->events('order_paid')->count('n')->sum('amount')->groupBy('city')->orderBy('city')
            ->between('2026-11-10T00:00:00Z', '2026-11-11T00:00:00Z'),
    };
}

function answer($result): array
{
    $m = $result->meta;

    return [
        'rows' => $result->rawRows->all(),
        'meta' => [
            'spec_version' => $m->specVersion,
            'columns' => array_map(static fn ($c) => ['name' => $c->name, 'type' => $c->type]
                + ($c->type === 'money' ? ['currency' => $c->currency, 'scale' => $c->scale] : []), $m->columns),
            'engine_version' => $m->engineVersion,
            'rows_scanned' => $m->rowsScanned,
            'skipped_lines' => $m->skippedLines,
            'cache_hit' => $m->cacheHit,
            'duration_ms' => $m->durationMs,
            'partitions_scanned' => $m->partitionsScanned,
            'rollup_used' => $m->rollupUsed,
            'truncated' => $m->truncated,
            'effective_limits' => $m->effectiveLimits,
            'effective_window' => $m->effectiveWindow === null ? null
                : ['from' => $m->effectiveWindow->from, 'to' => $m->effectiveWindow->to],
            'tzdata_version' => $m->tzdataVersion,
            'skipped_null_identity' => $m->skippedNullIdentity,
            'warnings' => array_values(array_filter($m->warnings, static fn ($w) => ! str_starts_with($w, 'transport_fallback: '))),
        ],
    ];
}

[, $op] = $argv;
$case = $argv[2] ?? 'dk';

try {
    $client = $app->make('astrolab');

    if ($op === 'spec') {
        echo Astrolab\Support\Json::encode(build($client, $case)->toSpec()), "\n";
    } elseif ($op === 'run') {
        emit(answer(build($client, $case)->get()));
    } elseif ($op === 'dk-query') {
        $result = build($client, 'dk')->get();
        emit(['rows' => $result->rawRows->all(), 'transport' => $result->meta->transport]);
    } elseif ($op === 'dk-ingest') {
        $client->track('dk_ingest', ['marker' => $case]);
        $client->flush();
        // A second flush, with nothing new tracked, must send nothing.
        $client->flush();
        emit(['warnings' => $recorder->lines]);
    } else {
        throw new InvalidArgumentException('unknown operation');
    }
} catch (AstrolabException $e) {
    emit(['error' => $e->errorCode() ?? $e::class]);
}
