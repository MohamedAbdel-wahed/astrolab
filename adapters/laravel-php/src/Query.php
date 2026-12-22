<?php

declare(strict_types=1);

namespace Astrolab;

use Astrolab\Contracts\QueryRunner;
use Astrolab\Exceptions\InvalidDuration;
use Astrolab\Exceptions\InvalidQuery;
use Astrolab\Jobs\ExportReport;
use Astrolab\Support\Json;
use Astrolab\Support\Name;
use Astrolab\Support\Rfc3339;
use Illuminate\Container\Container;
use Illuminate\Contracts\Bus\Dispatcher;
use DateTimeInterface;
use JsonSerializable;
use LogicException;

/**
 * The spec builder: fluent, immutable, and its only output is a spec document (`toSpec()`).
 *
 * Nothing here touches a source. `get()` / `export()` hand the finished spec to a QueryRunner.
 * Every method returns a NEW Query, so a half-built query can be shared and extended safely.
 *
 * What this class deliberately does NOT do:
 *  - resolve a relative window. `lastDays(30)` emits `{"last":{"days":30}}` and the core resolves
 *    it in `time.timezone` (decision A3). No calendar or timezone arithmetic exists in this file.
 *  - divide anything. `errorRate()` emits two measures; the caller (or Result) divides.
 */
final class Query implements JsonSerializable
{
    public const SPEC_VERSION = '1.0';

    private const RELATIVE_UNITS = [
        'minutes' => 525_600,
        'hours' => 8_760,
        'days' => 3_650,
        'weeks' => 520,
        'months' => 120,
    ];

    private const BUCKETS = [
        'none', 'minute', 'five_minutes', 'fifteen_minutes', 'hour', 'day', 'week', 'month', 'quarter', 'year',
    ];

    private const RESERVED = [
        'aggregate' => ['bucket'],
        'funnel' => ['step', 'event', 'identities', 'conversion_from_start', 'conversion_from_previous'],
        'retention' => ['cohort', 'offset', 'cohort_size', 'returned', 'rate', 'censored'],
        'threshold' => ['window_start', 'window_end', 'breached', 'first_breach_at', 'peak', 'peak_window_start', 'peak_window_end'],
    ];

    private const DURATION_UNITS = ['second' => 1, 'minute' => 60, 'hour' => 3600, 'day' => 86_400, 'week' => 604_800];

    /** Schema bounds for the per-query `limits` object. [min, max]. */
    private const LIMIT_BOUNDS = [
        'timeout_ms' => [1, 3_600_000],
        'max_memory_mb' => [16, 65_536],
        'max_rows_scanned' => [1, 100_000_000_000],
        'max_result_rows' => [1, 10_000_000],
        'max_group_cardinality' => [1, 50_000_000],
        'max_distinct_states' => [1, 1_000_000_000],
        'max_partitions_scanned' => [1, 100_000],
    ];

    /**
     * @var array<string, mixed>
     */
    private array $s;

    /**
     * @param  array<string, mixed>  $state
     */
    private function __construct(private readonly ?QueryRunner $runner, array $state)
    {
        $this->s = $state;
    }

    // ---- entry points -------------------------------------------------------------------------

    /** An empty aggregate query over the default event store. `Astrolab::events()` returns this. */
    public static function make(?QueryRunner $runner = null): self
    {
        return new self($runner, self::blank(['kind' => 'events']));
    }

    /** An aggregate query over a named log source. `Astrolab::logs('nginx')` returns this. */
    public static function onLogs(string $source, ?QueryRunner $runner = null): self
    {
        return new self($runner, self::blank(['kind' => 'logs', 'name' => Name::assert($source, 'log source')]));
    }

    /**
     * A query over an arbitrary configured source, as resolved by `Security`. `$name` is omitted
     * from the spec for the default event store.
     */
    public static function onSource(string $kind, ?string $name, ?QueryRunner $runner = null): self
    {
        if (! in_array($kind, ['events', 'logs'], true)) {
            throw new InvalidQuery('Source kind must be "events" or "logs".', 'spec_invalid');
        }
        if ($kind === 'logs' && $name === null) {
            throw new InvalidQuery('A log source needs a name.', 'spec_invalid');
        }
        $source = ['kind' => $kind];
        if ($name !== null) {
            $source['name'] = Name::assert($name, 'source');
        }

        return new self($runner, self::blank($source));
    }

    /**
     * A funnel over events. Each step is an event name, or `['event' => 'x', 'where' => Filter]`.
     *
     * @param  list<string|array{event: string, where?: Filter}>  $steps
     */
    public static function funnel(array $steps, ?QueryRunner $runner = null): self
    {
        if (! array_is_list($steps) || count($steps) < 2 || count($steps) > 10) {
            throw new InvalidQuery('A funnel needs between 2 and 10 steps.', 'spec_invalid');
        }

        $out = [];
        foreach ($steps as $step) {
            if (is_string($step)) {
                $step = ['event' => $step];
            }
            if (! is_array($step) || ! isset($step['event']) || ! is_string($step['event'])) {
                throw new InvalidQuery('Each funnel step is an event name or [\'event\' => name, \'where\' => Filter].', 'spec_invalid');
            }
            $node = ['event' => Name::assert($step['event'], 'funnel step event')];
            if (isset($step['where'])) {
                if (! $step['where'] instanceof Filter) {
                    throw new InvalidQuery('A funnel step "where" must be an Astrolab\\Filter.', 'spec_invalid');
                }
                $node['filter'] = $step['where']->toArray();
            }
            $out[] = $node;
        }

        $state = self::blank(['kind' => 'events']);
        $state['kind'] = 'funnel';
        $state['steps'] = $out;
        $state['mode'] = 'ordered';

        return new self($runner, $state);
    }

    /** A retention analysis over events. `Astrolab::retention('user_signed_up')` returns this. */
    public static function retention(string $cohortEvent, ?QueryRunner $runner = null): self
    {
        $state = self::blank(['kind' => 'events']);
        $state['kind'] = 'retention';
        $state['cohort_event'] = Name::assert($cohortEvent, 'cohort event');
        $state['offset_unit'] = 'day';

        return new self($runner, $state);
    }

    /**
     * Re-bind to a runner. Reports build their own Query (e.g. `Query::funnel()`), and the client
     * binds the result so `get()` works whichever way it was started.
     */
    public function bindTo(?QueryRunner $runner): self
    {
        $clone = clone $this;

        return new self($runner, $clone->s);
    }

    // ---- naming -------------------------------------------------------------------------------

    /**
     * Attach the advisory `report` name. It is an identifier, so a kebab-case report name is
     * folded to snake_case (`daily-revenue` -> `daily_revenue`).
     */
    public function named(string $reportName): self
    {
        $identifier = str_replace('-', '_', $reportName);
        Name::assert($identifier, 'report');

        return $this->with('report', $identifier);
    }

    public function reportName(): ?string
    {
        /** @var ?string */
        return $this->s['report'];
    }

    // ---- scope --------------------------------------------------------------------------------

    /**
     * Switch this query to a named log source (before adding measures). Lets a Report, which is
     * handed an events query, read logs: `$q->logs('nginx')->slowestEndpoints()`.
     */
    public function logs(string $source): self
    {
        $this->assertKind(['aggregate', 'threshold'], 'logs()');
        if ($this->s['events'] !== null) {
            throw new InvalidQuery('logs() cannot follow events(): a log source has no event names (source_query_mismatch).', 'spec_invalid');
        }

        return $this->with('source', ['kind' => 'logs', 'name' => Name::assert($source, 'log source')]);
    }

    /**
     * Match these event names. Meaningful on event sources only; a log source has no events.
     */
    public function events(string ...$names): self
    {
        $this->assertKind(['aggregate', 'threshold'], 'events()');
        if ($this->sourceKind() === 'logs') {
            throw new InvalidQuery('events() is not valid on a log source; logs have no event names (source_query_mismatch).', 'spec_invalid');
        }
        if ($names === [] || count($names) > 64) {
            throw new InvalidQuery('events() needs between 1 and 64 event names.', 'spec_invalid');
        }
        $unique = [];
        foreach ($names as $name) {
            $unique[Name::assert($name, 'event')] = true;
        }

        return $this->with('events', array_keys($unique));
    }

    /**
     * Add a filter, AND-ed with any earlier one. See Filter::where() for the argument forms.
     * Also accepts a prebuilt Filter: `where(Filter::any(...))`.
     */
    public function where(string|Filter $field, mixed $operatorOrValue = null, mixed $value = null): self
    {
        $filter = $field instanceof Filter ? $field : Filter::where(...func_get_args());

        return $this->with('filters', [...$this->filters(), $filter]);
    }

    /** @param  list<mixed>  $values */
    public function whereIn(string $field, array $values): self
    {
        return $this->where(Filter::in($field, $values));
    }

    /** @param  list<mixed>  $values */
    public function whereNotIn(string $field, array $values): self
    {
        return $this->where(Filter::notIn($field, $values));
    }

    public function whereBetween(string $field, mixed $low, mixed $high): self
    {
        return $this->where(Filter::between($field, $low, $high));
    }

    public function whereNull(string $field): self
    {
        return $this->where(Filter::whereNull($field));
    }

    public function whereNotNull(string $field): self
    {
        return $this->where(Filter::whereNotNull($field));
    }

    /** At least one of these must hold (an `any` node), AND-ed with the rest of the query's filters. */
    public function whereAny(Filter ...$filters): self
    {
        return $this->where(Filter::any(...$filters));
    }

    // ---- measures -----------------------------------------------------------------------------

    public function count(?string $as = null, ?Filter $where = null): self
    {
        return $this->measure('count', null, $as ?? 'count', $where);
    }

    public function sum(string $field, ?string $as = null, ?Filter $where = null): self
    {
        return $this->measure('sum', $field, $as, $where);
    }

    public function avg(string $field, ?string $as = null, ?Filter $where = null): self
    {
        return $this->measure('avg', $field, $as, $where);
    }

    public function min(string $field, ?string $as = null, ?Filter $where = null): self
    {
        return $this->measure('min', $field, $as, $where);
    }

    public function max(string $field, ?string $as = null, ?Filter $where = null): self
    {
        return $this->measure('max', $field, $as, $where);
    }

    public function countDistinct(string $field, ?string $as = null, ?Filter $where = null): self
    {
        return $this->measure('count_distinct', $field, $as, $where);
    }

    /**
     * R-7 linear-interpolated quantile, `0 < $q < 1` exclusive (use min()/max() for the ends).
     */
    public function quantile(string $field, float $q, ?string $as = null, ?Filter $where = null): self
    {
        if (! is_finite($q) || $q <= 0.0 || $q >= 1.0) {
            throw new InvalidQuery('quantile q must be strictly between 0 and 1; use min() or max() for the ends.', 'spec_invalid');
        }

        $default = $as ?? $field.'_p'.str_replace('.', '_', rtrim(rtrim(sprintf('%.6F', $q * 100), '0'), '.'));

        return $this->measure('quantile', $field, $default, $where, $q);
    }

    // ---- grouping, ordering, paging -----------------------------------------------------------

    public function groupBy(string $field, ?string $as = null): self
    {
        $this->assertKind(['aggregate', 'funnel', 'threshold'], 'groupBy()');
        $dimension = ['field' => Name::assert($field)];
        if ($as !== null) {
            $dimension['as'] = Name::assert($as, 'output column');
        }

        return $this->with('group_by', [...$this->listOf('group_by'), $dimension]);
    }

    /**
     * @param  'asc'|'desc'  $dir
     * @param  'first'|'last'|null  $nulls
     */
    public function orderBy(string $key, string $dir = 'asc', ?string $nulls = null): self
    {
        $this->assertKind(['aggregate', 'threshold'], 'orderBy()');
        if (! in_array($dir, ['asc', 'desc'], true)) {
            throw new InvalidQuery('orderBy direction must be "asc" or "desc".', 'spec_invalid');
        }
        $item = ['key' => Name::assert($key, 'order key'), 'dir' => $dir];
        if ($nulls !== null) {
            if (! in_array($nulls, ['first', 'last'], true)) {
                throw new InvalidQuery('orderBy nulls must be "first" or "last".', 'spec_invalid');
            }
            $item['nulls'] = $nulls;
        }

        return $this->with('order_by', [...$this->listOf('order_by'), $item]);
    }

    public function limit(int $rows): self
    {
        $this->assertKind(['aggregate', 'threshold'], 'limit()');
        if ($rows < 1 || $rows > 1_000_000) {
            throw new InvalidQuery('limit must be between 1 and 1000000.', 'spec_invalid');
        }

        return $this->with('limit', $rows);
    }

    public function offset(int $rows): self
    {
        $this->assertKind(['aggregate'], 'offset()');
        if ($rows < 0 || $rows > 10_000_000) {
            throw new InvalidQuery('offset must be between 0 and 10000000.', 'spec_invalid');
        }

        return $this->with('offset', $rows);
    }

    // ---- time ---------------------------------------------------------------------------------

    /**
     * An absolute window: `$from` inclusive, `$to` exclusive. Strings must already be RFC 3339 with
     * an explicit offset; a DateTimeInterface keeps its own offset. Nothing is converted or rounded.
     */
    public function between(DateTimeInterface|string $from, DateTimeInterface|string $to): self
    {
        $fromText = Rfc3339::from($from, 'between() $from');
        $toText = Rfc3339::from($to, 'between() $to');

        $fromAt = $from instanceof DateTimeInterface ? $from : Rfc3339::parse($fromText);
        $toAt = $to instanceof DateTimeInterface ? $to : Rfc3339::parse($toText);
        if ($fromAt !== null && $toAt !== null && $fromAt >= $toAt) {
            throw new InvalidQuery('between() needs $from < $to (from is inclusive, to exclusive).', 'spec_invalid');
        }

        return $this->with('window', ['from' => $fromText, 'to' => $toText]);
    }

    public function lastMinutes(int $n): self
    {
        return $this->last('minutes', $n);
    }

    public function lastHours(int $n): self
    {
        return $this->last('hours', $n);
    }

    /** Emits `{"last":{"days":N}}` UNRESOLVED. The core turns it into instants (A3). */
    public function lastDays(int $n): self
    {
        return $this->last('days', $n);
    }

    public function lastWeeks(int $n): self
    {
        return $this->last('weeks', $n);
    }

    public function lastMonths(int $n): self
    {
        return $this->last('months', $n);
    }

    /** The timestamp column to filter on. Omitted means the source's configured default. */
    public function timeField(string $field): self
    {
        return $this->with('time_field', Name::assert($field, 'time field'));
    }

    /** IANA zone name for bucket boundaries. Passed through; validated by the core's tz database. */
    public function timezone(string $zone): self
    {
        if (preg_match('/^[A-Za-z][A-Za-z0-9_+.\/-]{0,63}$/D', $zone) !== 1) {
            throw new InvalidQuery('timezone must be an IANA zone name such as "UTC" or "Africa/Cairo".', 'spec_invalid');
        }

        return $this->with('timezone', $zone);
    }

    public function weekStart(string $day): self
    {
        if (! in_array($day, ['monday', 'sunday'], true)) {
            throw new InvalidQuery('weekStart must be "monday" or "sunday".', 'spec_invalid');
        }

        return $this->with('week_start', $day);
    }

    /**
     * Time buckets for an aggregate; the cohort grain for retention (`daily`, `weekly`, `monthly`).
     * A funnel or threshold has no bucket and refuses one.
     */
    public function bucket(string $bucket): self
    {
        if (! in_array($bucket, self::BUCKETS, true)) {
            throw new InvalidQuery('Unknown bucket "'.$bucket.'".', 'spec_invalid');
        }

        return match ($this->s['kind']) {
            'aggregate' => $this->with('bucket', $bucket),
            'retention' => in_array($bucket, ['day', 'week', 'month'], true)
                ? $this->with('cohort_bucket', $bucket)
                : throw new InvalidQuery('A retention cohort bucket is day, week or month.', 'spec_invalid'),
            default => throw new InvalidQuery(sprintf('A %s query has no time bucket (time.bucket must stay "none").', $this->s['kind']), 'spec_invalid'),
        };
    }

    public function minutely(): self
    {
        return $this->bucket('minute');
    }

    public function hourly(): self
    {
        return $this->bucket('hour');
    }

    public function daily(): self
    {
        return $this->bucket('day');
    }

    public function weekly(): self
    {
        return $this->bucket('week');
    }

    public function monthly(): self
    {
        return $this->bucket('month');
    }

    public function quarterly(): self
    {
        return $this->bucket('quarter');
    }

    public function yearly(): self
    {
        return $this->bucket('year');
    }

    // ---- funnel / retention / threshold -------------------------------------------------------

    /** The field identifying the actor across steps (funnel) or cohort members (retention). */
    public function identity(string $field): self
    {
        $this->assertKind(['funnel', 'retention'], 'identity()');

        return $this->with('identity', Name::assert($field, 'identity'));
    }

    /**
     * Funnel time budget from step 1 to the last step, as a string matching the closed grammar
     * `^\d{1,6} (second|minute|hour|day|week)s?$`. It is not a date parser.
     */
    public function within(string $duration): self
    {
        $this->assertKind(['funnel'], 'within()');

        return $this->with('within_seconds', self::parseDuration($duration));
    }

    public function anyOrder(): self
    {
        $this->assertKind(['funnel'], 'anyOrder()');

        return $this->with('mode', 'any_order');
    }

    public function ordered(): self
    {
        $this->assertKind(['funnel'], 'ordered()');

        return $this->with('mode', 'ordered');
    }

    /** Event counted as a return. Omitted means the cohort event itself. */
    public function returnEvent(string $event): self
    {
        $this->assertKind(['retention'], 'returnEvent()');

        return $this->with('return_event', Name::assert($event, 'return event'));
    }

    /** @param  list<int>  $offsets */
    public function days(array $offsets): self
    {
        return $this->offsets($offsets, 'day');
    }

    /** @param  list<int>  $offsets */
    public function weeks(array $offsets): self
    {
        return $this->offsets($offsets, 'week');
    }

    /** @param  list<int>  $offsets */
    public function months(array $offsets): self
    {
        return $this->offsets($offsets, 'month');
    }

    /**
     * Turn this query into a threshold query (breach detection). Needs exactly one measure.
     * `failedLogins()` returns one already set up.
     */
    public function threshold(int|float $value, string $op = 'gte'): self
    {
        $this->assertKind(['aggregate', 'threshold'], 'threshold()');
        if (is_float($value) && ! is_finite($value)) {
            throw new InvalidQuery('threshold value must be finite.', 'spec_invalid');
        }
        if (is_int($value) && abs($value) > Filter::MAX_SAFE_INT) {
            throw new InvalidQuery('threshold value is beyond 2^53 (semantics section 14).', 'spec_invalid');
        }
        $op = ['>=' => 'gte', '>' => 'gt', '<=' => 'lte', '<' => 'lt'][$op] ?? $op;
        if (! in_array($op, ['gte', 'gt', 'lte', 'lt'], true)) {
            throw new InvalidQuery('threshold op must be gte, gt, lte or lt.', 'spec_invalid');
        }

        return $this->with('kind', 'threshold')->with('threshold_value', $value)->with('threshold_op', $op);
    }

    /**
     * Switch to a threshold query without fixing its value yet. Used by presets such as
     * `Security::failedLogins()`; callers then finish with `threshold($value)`.
     */
    public function asThreshold(): self
    {
        $this->assertKind(['aggregate', 'threshold'], 'asThreshold()');

        return $this->with('kind', 'threshold');
    }

    public function perSeconds(int $seconds): self
    {
        return $this->window($seconds);
    }

    public function perMinutes(int $minutes): self
    {
        return $this->window($minutes * 60);
    }

    public function perHours(int $hours): self
    {
        return $this->window($hours * 3600);
    }

    /** Evaluate continuously over `(t - window, t]`; closes the pacing evasion tumbling leaves open (A5). */
    public function sliding(): self
    {
        $this->assertKind(['threshold'], 'sliding()');

        return $this->with('window_mode', 'sliding');
    }

    /** Fixed windows aligned to the Unix epoch in UTC. The schema default, so it is omitted from the spec. */
    public function tumbling(): self
    {
        $this->assertKind(['threshold'], 'tumbling()');

        return $this->with('window_mode', 'tumbling');
    }

    // ---- log presets --------------------------------------------------------------------------

    /**
     * p95 request time and request count per endpoint, slowest first. Log sources only.
     *
     * `$field` is the grouped column. It defaults to `endpoint`, the config-normalised field (as in
     * the reference spec `nginx-slowest-endpoints.json`), which is what keeps `/users/1`,
     * `/users/2` ... from becoming millions of groups (semantics section 8). Pass `'path'` for the
     * raw path.
     */
    public function slowestEndpoints(int $n = 10, string $field = 'endpoint'): self
    {
        $this->assertLogs('slowestEndpoints()');
        $this->assertKind(['aggregate'], 'slowestEndpoints()');

        return $this
            ->with('select', [])->with('group_by', [])->with('order_by', [])
            ->quantile('request_time', 0.95, 'p95_request_time')
            ->count('requests')
            ->groupBy($field)
            ->orderBy('p95_request_time', 'desc')
            ->limit($n);
    }

    /**
     * Total requests and `status >= 400` requests as TWO measures of ONE query, using the
     * per-measure filter. The spec has no arithmetic: dividing `errors` by `requests` is done by
     * Result::errorRate() after the rows come back.
     */
    public function errorRate(): self
    {
        $this->assertLogs('errorRate()');
        $this->assertKind(['aggregate'], 'errorRate()');

        return $this
            ->with('select', [])->with('order_by', [])
            ->count('requests')
            ->count('errors', Filter::where('status', '>=', 400))
            ->orderBy('errors', 'desc');
    }

    public function byEndpoint(string $field = 'endpoint'): self
    {
        $this->assertLogs('byEndpoint()');

        return $this->with('group_by', [])->groupBy($field);
    }

    // ---- limits, cache, output ----------------------------------------------------------------

    /**
     * Lower a limit for this query. A caller may only LOWER limits: the engine clamps every value
     * to its configured maximum and reports the effective value in `meta.effective_limits`.
     *
     * @param  array<string, int>  $limits
     */
    public function withLimits(array $limits): self
    {
        foreach ($limits as $name => $value) {
            if (! isset(self::LIMIT_BOUNDS[$name])) {
                throw new InvalidQuery(sprintf('Unknown limit "%s".', $name), 'spec_invalid');
            }
            [$min, $max] = self::LIMIT_BOUNDS[$name];
            if (! is_int($value) || $value < $min || $value > $max) {
                throw new InvalidQuery(sprintf('Limit %s must be an integer between %d and %d.', $name, $min, $max), 'spec_invalid');
            }
        }

        return $this->with('limits', [...$this->listOf('limits'), ...$limits]);
    }

    /**
     * Ask the engine to cache this answer for `$seconds`. `$refresh` bypasses and rewrites a stored entry.
     * The engine owns the cache key: it hashes the RESOLVED window, which no adapter can compute.
     */
    public function cached(int $seconds, bool $refresh = false): self
    {
        if ($seconds < 1 || $seconds > 2_592_000) {
            throw new InvalidQuery('cached() ttl must be between 1 and 2592000 seconds.', 'spec_invalid');
        }

        return $this->with('cache', ['ttl_seconds' => $seconds] + ($refresh ? ['refresh' => true] : []));
    }

    public function hasCache(): bool
    {
        return $this->s['cache'] !== null;
    }

    /**
     * Deliver the result as a file in the configured export dir instead of rows. `$filename` is one
     * path component; the engine joins it to `storage.export_dir`.
     *
     * @param  'csv'|'parquet'|'ndjson'|null  $format  Inferred from the extension when null.
     * @param  'none'|'gzip'|'zstd'  $compression
     */
    public function exportAs(string $filename, ?string $format = null, string $compression = 'none', bool $overwrite = false): self
    {
        if (preg_match('/^[A-Za-z0-9][A-Za-z0-9._-]{0,127}$/D', $filename) !== 1 || str_contains($filename, '..')) {
            throw new InvalidQuery(
                'Export filename must be a single path component matching ^[A-Za-z0-9][A-Za-z0-9._-]{0,127}$ with no "..". It is never a path.',
                'spec_invalid',
            );
        }

        $format ??= strtolower(pathinfo($filename, PATHINFO_EXTENSION));
        if (! in_array($format, ['csv', 'parquet', 'ndjson'], true)) {
            throw new InvalidQuery('Export format must be csv, parquet or ndjson (pass $format when the extension does not say).', 'spec_invalid');
        }
        if (! in_array($compression, ['none', 'gzip', 'zstd'], true)) {
            throw new InvalidQuery('Export compression must be none, gzip or zstd.', 'spec_invalid');
        }

        $output = ['format' => $format, 'filename' => $filename];
        if ($compression !== 'none') {
            $output['compression'] = $compression;
        }
        if ($overwrite) {
            $output['overwrite'] = true;
        }

        return $this->with('output', $output);
    }

    // ---- terminals ----------------------------------------------------------------------------

    public function get(): Result
    {
        return $this->boundRunner()->execute($this);
    }

    /**
     * Run the query and write the result to `$filename` in the export dir. Blocking; see exportLater().
     *
     * @param  'csv'|'parquet'|'ndjson'|null  $format
     */
    public function export(string $filename, ?string $format = null, string $compression = 'none', bool $overwrite = false): ExportResult
    {
        return $this->boundRunner()->export($this->exportAs($filename, $format, $compression, $overwrite));
    }

    /**
     * Queue the export (`Astrolab\Jobs\ExportReport`) instead of blocking the request. The spec is
     * built and validated NOW, so a bad query fails in the caller, not in the worker.
     *
     * @param  'csv'|'parquet'|'ndjson'|null  $format
     */
    public function exportLater(string $filename, ?string $format = null, string $compression = 'none', bool $overwrite = false): void
    {
        $job = new ExportReport($this->exportAs($filename, $format, $compression, $overwrite)->toSpec());

        Container::getInstance()->make(Dispatcher::class)->dispatch($job);
    }

    /**
     * The finished, validated spec document. Throws InvalidQuery for anything the schema or
     * semantics would reject, before any I/O.
     *
     * @return array<string, mixed>
     */
    public function toSpec(): array
    {
        $spec = ['spec_version' => self::SPEC_VERSION];
        if ($this->s['report'] !== null) {
            $spec['report'] = $this->s['report'];
        }
        $spec['source'] = $this->s['source'];
        $spec['time'] = $this->timeSpec();
        $spec['query'] = $this->querySpec();
        if ($this->s['limits'] !== []) {
            $spec['limits'] = $this->s['limits'];
        }
        if ($this->s['output'] !== null) {
            $spec['output'] = $this->s['output'];
        }
        if ($this->s['cache'] !== null) {
            $spec['cache'] = $this->s['cache'];
        }

        // Round-trip through the codec so NaN, malformed UTF-8 and the like fail here with an
        // InvalidSpec, not as a confusing error from the engine.
        Json::encode($spec);

        return $spec;
    }

    public function toJson(): string
    {
        return Json::encode($this->toSpec());
    }

    /** @return array<string, mixed> */
    public function jsonSerialize(): array
    {
        return $this->toSpec();
    }

    // ---- internals ----------------------------------------------------------------------------

    /**
     * @param  array<string, mixed>  $source
     * @return array<string, mixed>
     */
    private static function blank(array $source): array
    {
        return [
            'kind' => 'aggregate',
            'report' => null,
            'source' => $source,
            'window' => null,
            'time_field' => null,
            'timezone' => null,
            'week_start' => null,
            'bucket' => null,
            'events' => null,
            'filters' => [],
            'select' => [],
            'group_by' => [],
            'order_by' => [],
            'limit' => null,
            'offset' => null,
            'limits' => [],
            'cache' => null,
            'output' => null,
        ];
    }

    private function with(string $key, mixed $value): self
    {
        $clone = clone $this;
        $clone->s[$key] = $value;

        return $clone;
    }

    private function boundRunner(): QueryRunner
    {
        return $this->runner
            ?? throw new LogicException('This Query is not bound to a client. Start it from Astrolab::events(), ::logs(), ::report() ... instead of Query::make().');
    }

    /** @return list<Filter> */
    private function filters(): array
    {
        /** @var list<Filter> */
        return $this->s['filters'];
    }

    /**
     * @return array<mixed>
     */
    private function listOf(string $key): array
    {
        /** @var array<mixed> */
        return $this->s[$key];
    }

    private function sourceKind(): string
    {
        /** @var array{kind: string} $source */
        $source = $this->s['source'];

        return $source['kind'];
    }

    /** @param  list<string>  $kinds */
    private function assertKind(array $kinds, string $method): void
    {
        if (! in_array($this->s['kind'], $kinds, true)) {
            throw new InvalidQuery(sprintf('%s is not valid on a %s query.', $method, $this->s['kind']), 'spec_invalid');
        }
    }

    private function assertLogs(string $method): void
    {
        if ($this->sourceKind() !== 'logs') {
            throw new InvalidQuery(sprintf('%s is only valid on a log source: start from Astrolab::logs(\'name\').', $method), 'spec_invalid');
        }
    }

    private function last(string $unit, int $n): self
    {
        $max = self::RELATIVE_UNITS[$unit];
        if ($n < 1 || $n > $max) {
            throw new InvalidQuery(sprintf('last %s must be between 1 and %d.', $unit, $max), 'spec_invalid');
        }

        // Deliberately no arithmetic: the unit and count travel to the core untouched (A3).
        return $this->with('window', ['last' => [$unit => $n]]);
    }

    private function window(int $seconds): self
    {
        $this->assertKind(['threshold'], 'a threshold window');
        if ($seconds < 1 || $seconds > 86_400) {
            throw new InvalidQuery('A threshold window must be between 1 second and 24 hours.', 'spec_invalid');
        }

        return $this->with('window_seconds', $seconds);
    }

    /** @param  list<int>  $offsets */
    private function offsets(array $offsets, string $unit): self
    {
        $this->assertKind(['retention'], $unit.'s()');
        if ($offsets === [] || count($offsets) > 24 || ! array_is_list($offsets)) {
            throw new InvalidQuery('Retention needs between 1 and 24 offsets, as a list.', 'spec_invalid');
        }
        foreach ($offsets as $o) {
            if (! is_int($o) || $o < 0 || $o > 365) {
                throw new InvalidQuery('Each retention offset is an integer from 0 to 365.', 'spec_invalid');
            }
        }
        if (count(array_unique($offsets)) !== count($offsets)) {
            throw new InvalidQuery('Retention offsets must be unique.', 'spec_invalid');
        }

        return $this->with('offsets', $offsets)->with('offset_unit', $unit);
    }

    private function measure(string $fn, ?string $field, ?string $as, ?Filter $where, ?float $q = null): self
    {
        $this->assertKind(['aggregate', 'threshold'], $fn.'()');

        $measure = ['as' => Name::assert($as ?? ($field.'_'.$fn), 'measure alias')];
        $measure['fn'] = $fn;
        if ($field !== null) {
            $measure['field'] = Name::assert($field);
        }
        if ($q !== null) {
            $measure['q'] = $q;
        }
        if ($where !== null) {
            $measure['filter'] = $where->toArray();
        }

        return $this->with('select', [...$this->listOf('select'), $measure]);
    }

    /**
     * Parse the closed duration grammar into seconds. Anything else is InvalidDuration.
     */
    public static function parseDuration(string $duration): int
    {
        if (preg_match('/^(\d{1,6}) (second|minute|hour|day|week)s?$/D', $duration, $m) !== 1) {
            throw new InvalidDuration(sprintf(
                'Invalid duration "%s". Use "<n> <unit>" with unit second|minute|hour|day|week (optionally plural), e.g. "1 day" or "90 minutes". This is not a general date parser.',
                mb_check_encoding($duration, 'UTF-8') ? mb_substr($duration, 0, 40, 'UTF-8') : '(invalid UTF-8)',
            ), 'spec_invalid');
        }

        $seconds = (int) $m[1] * self::DURATION_UNITS[$m[2]];
        if ($seconds < 1 || $seconds > 2_592_000) {
            throw new InvalidDuration('A funnel window must be between 1 second and 30 days.', 'spec_invalid');
        }

        return $seconds;
    }

    /**
     * @return array<string, mixed>
     */
    private function timeSpec(): array
    {
        $window = $this->s['window'];
        if ($window === null) {
            throw new InvalidQuery('A query needs a time window: call between($from, $to) or lastDays()/lastHours()/....', 'spec_invalid');
        }

        $time = [];
        if ($this->s['time_field'] !== null) {
            $time['field'] = $this->s['time_field'];
        }
        $time += $window;

        $bucket = $this->s['bucket'];
        if ($bucket !== null) {
            $time['bucket'] = $bucket;
        }
        // A bucket needs a zone to be unambiguous; the spec's own default is UTC, stated explicitly.
        $timezone = $this->s['timezone'] ?? ($bucket !== null ? 'UTC' : null);
        if ($timezone !== null) {
            $time['timezone'] = $timezone;
        }
        if ($this->s['week_start'] !== null) {
            $time['week_start'] = $this->s['week_start'];
        }

        return $time;
    }

    /**
     * @return array<string, mixed>
     */
    private function querySpec(): array
    {
        return match ($this->s['kind']) {
            'aggregate' => $this->aggregateSpec(),
            'funnel' => $this->funnelSpec(),
            'retention' => $this->retentionSpec(),
            'threshold' => $this->thresholdSpec(),
            default => throw new LogicException('Unreachable query kind.'),
        };
    }

    /**
     * @return array<string, mixed>
     */
    private function combinedFilter(): ?array
    {
        $filters = $this->filters();
        if ($filters === []) {
            return null;
        }

        $combined = count($filters) === 1 ? $filters[0] : Filter::all(...$filters);

        return $combined->toArray();
    }

    /**
     * Output-name uniqueness and reserved-column collisions (semantics section 12), checked early.
     *
     * @param  list<array<string, mixed>>  $measures
     */
    private function assertOutputNames(array $measures): void
    {
        $names = [];
        foreach ($measures as $m) {
            $names[] = $m['as'];
        }
        foreach ($this->listOf('group_by') as $d) {
            $names[] = $d['as'] ?? $d['field'];
        }

        $reserved = self::RESERVED[$this->s['kind']];
        foreach ($names as $name) {
            if (in_array($name, $reserved, true) && ! ($this->s['kind'] === 'aggregate' && ($this->s['bucket'] ?? 'none') === 'none')) {
                throw new InvalidQuery(sprintf('Output name "%s" collides with a reserved %s result column.', $name, $this->s['kind']), 'spec_invalid');
            }
        }
        if (count(array_unique($names)) !== count($names)) {
            throw new InvalidQuery('Measure and group_by output names must be unique; pass distinct $as values.', 'spec_invalid');
        }
    }

    /**
     * @return array<string, mixed>
     */
    private function aggregateSpec(): array
    {
        $select = $this->listOf('select');
        if ($select === []) {
            throw new InvalidQuery('An aggregate query needs at least one measure: count(), sum(), countDistinct(), avg(), min(), max() or quantile().', 'spec_invalid');
        }
        if (count($select) > 16 || count($this->listOf('group_by')) > 8 || count($this->listOf('order_by')) > 4) {
            throw new InvalidQuery('An aggregate allows at most 16 measures, 8 group_by columns and 4 order_by keys.', 'spec_invalid');
        }
        $this->assertOutputNames($select);

        $q = ['kind' => 'aggregate'];
        if ($this->s['events'] !== null) {
            $q['events'] = $this->s['events'];
        }
        if (($filter = $this->combinedFilter()) !== null) {
            $q['filter'] = $filter;
        }
        $q['select'] = $select;
        foreach (['group_by', 'order_by'] as $key) {
            if ($this->s[$key] !== []) {
                $q[$key] = $this->s[$key];
            }
        }
        foreach (['limit', 'offset'] as $key) {
            if ($this->s[$key] !== null) {
                $q[$key] = $this->s[$key];
            }
        }

        return $q;
    }

    /**
     * @return array<string, mixed>
     */
    private function funnelSpec(): array
    {
        if (! isset($this->s['identity'], $this->s['within_seconds'])) {
            throw new InvalidQuery('A funnel needs identity() and within().', 'spec_invalid');
        }
        if (count($this->listOf('group_by')) > 4) {
            throw new InvalidQuery('A funnel allows at most 4 group_by columns.', 'spec_invalid');
        }
        $this->assertOutputNames([]);

        $q = [
            'kind' => 'funnel',
            'steps' => $this->s['steps'],
            'identity' => $this->s['identity'],
            'within_seconds' => $this->s['within_seconds'],
            'mode' => $this->s['mode'],
        ];
        if (($filter = $this->combinedFilter()) !== null) {
            $q['filter'] = $filter;
        }
        if ($this->s['group_by'] !== []) {
            $q['group_by'] = $this->s['group_by'];
        }

        return $q;
    }

    /**
     * @return array<string, mixed>
     */
    private function retentionSpec(): array
    {
        foreach (['identity' => 'identity()', 'cohort_bucket' => 'daily()/weekly()/monthly()', 'offsets' => 'days()/weeks()/months()'] as $key => $call) {
            if (! isset($this->s[$key])) {
                throw new InvalidQuery(sprintf('A retention query needs %s.', $call), 'spec_invalid');
            }
        }

        $q = ['kind' => 'retention', 'cohort_event' => $this->s['cohort_event']];
        if (isset($this->s['return_event'])) {
            $q['return_event'] = $this->s['return_event'];
        }
        $q['identity'] = $this->s['identity'];
        $q['cohort_bucket'] = $this->s['cohort_bucket'];
        $q['offsets'] = $this->s['offsets'];
        $q['offset_unit'] = $this->s['offset_unit'];
        if (($filter = $this->combinedFilter()) !== null) {
            $q['filter'] = $filter;
        }

        return $q;
    }

    /**
     * @return array<string, mixed>
     */
    private function thresholdSpec(): array
    {
        $select = $this->listOf('select');
        if (count($select) !== 1) {
            throw new InvalidQuery('A threshold query takes exactly one measure.', 'spec_invalid');
        }
        if (! isset($this->s['window_seconds'])) {
            throw new InvalidQuery('A threshold query needs a window: perSeconds(), perMinutes() or perHours().', 'spec_invalid');
        }
        if (count($this->listOf('group_by')) > 4) {
            throw new InvalidQuery('A threshold allows at most 4 group_by columns.', 'spec_invalid');
        }
        if (! isset($this->s['threshold_value'], $this->s['threshold_op'])) {
            throw new InvalidQuery('A threshold query needs threshold($value).', 'spec_invalid');
        }
        $sliding = ($this->s['window_mode'] ?? 'tumbling') === 'sliding';
        if ($sliding && ! in_array($select[0]['fn'], ['count', 'sum'], true)) {
            throw new InvalidQuery('Sliding windows support only the count and sum measures in v1 (decision A9).', 'spec_invalid');
        }
        $this->assertOutputNames($select);

        $q = ['kind' => 'threshold'];
        if ($this->s['events'] !== null) {
            $q['events'] = $this->s['events'];
        }
        if (($filter = $this->combinedFilter()) !== null) {
            $q['filter'] = $filter;
        }
        $q['measure'] = $select[0];
        if ($this->s['group_by'] !== []) {
            $q['group_by'] = $this->s['group_by'];
        }
        $q['window_seconds'] = $this->s['window_seconds'];
        if ($sliding) {
            $q['window_mode'] = 'sliding';
        }
        $q['op'] = $this->s['threshold_op'];
        $q['value'] = $this->s['threshold_value'];
        if ($this->s['order_by'] !== []) {
            $q['order_by'] = $this->s['order_by'];
        }
        if ($this->s['limit'] !== null) {
            $q['limit'] = $this->s['limit'];
        }

        return $q;
    }
}
