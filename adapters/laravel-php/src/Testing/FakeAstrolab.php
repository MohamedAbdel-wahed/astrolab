<?php

declare(strict_types=1);

namespace Astrolab\Testing;

use Astrolab\Contracts\AstrolabClient;
use Astrolab\Entries;
use Astrolab\EntryQuery;
use Astrolab\Exceptions\AstrolabException;
use Astrolab\Exceptions\UnknownReport;
use Astrolab\ExportResult;
use Astrolab\Query;
use Astrolab\Reports\ReportRegistry;
use Astrolab\Result;
use Astrolab\Security;
use Astrolab\Support\EventNormalizer;
use Astrolab\Support\Name;
use Astrolab\Support\Settings;
use Closure;
use Illuminate\Support\Collection;
use PHPUnit\Framework\Assert;

/**
 * In-memory stand-in for the real client. Nothing here touches disk, a socket or a process.
 *
 * It implements the SAME interface as `Astrolab\Astrolab`, and `track()` runs through the same
 * EventNormalizer, so it refuses exactly what the real client refuses.
 */
final class FakeAstrolab implements AstrolabClient
{
    /** @var list<array<string, mixed>> */
    private array $tracked = [];

    /** @var array<string, Result> */
    private array $reportResults = [];

    private ?Result $defaultResult = null;

    private ?Entries $entriesResult = null;

    /** @var list<array<string, mixed>> */
    private array $askedEntries = [];

    /** @var list<array<string, mixed>> */
    private array $executed = [];

    private readonly Settings $settings;

    /** @var list<string> */
    private readonly array $moneyFields;

    /**
     * @param  array<string, mixed>  $config  The `astrolab` config array (money fields, security presets).
     */
    public function __construct(array $config = [], private readonly ?ReportRegistry $reports = null)
    {
        $this->settings = new Settings($config);
        $this->moneyFields = $this->settings->moneyFields();
    }

    // ---- AstrolabClient -----------------------------------------------------------------------

    public function track(string $name, array $properties = []): void
    {
        $this->tracked[] = EventNormalizer::normalize($name, $properties, $this->moneyFields);
    }

    public function events(string ...$names): Query
    {
        $query = Query::make($this);

        return $names === [] ? $query : $query->events(...$names);
    }

    public function logs(string $source): Query
    {
        return Query::onLogs($source, $this);
    }

    public function entries(string $source): EntryQuery
    {
        return new EntryQuery(function (array $payload): Entries {
            $this->askedEntries[] = $payload;

            return $this->entriesResult
                ?? throw new AstrolabException('FakeAstrolab has no log entries. Call Astrolab::fakeEntries($answer).');
        }, ['source' => Name::assert($source, 'log source')]);
    }

    public function funnel(array $steps): Query
    {
        return Query::funnel($steps, $this);
    }

    public function retention(string $cohortEvent): Query
    {
        return Query::retention($cohortEvent, $this);
    }

    public function security(): Security
    {
        return new Security($this->settings, $this);
    }

    public function report(string $name): Query
    {
        $identifier = str_replace('-', '_', $name);

        // A stubbed report needs no class on disk: tests of callers should not depend on one.
        if (isset($this->reportResults[$identifier]) || $this->reports === null) {
            if (! isset($this->reportResults[$identifier])) {
                throw new UnknownReport(sprintf('No report "%s" is faked and no report registry is available.', $name));
            }

            // The placeholder measure keeps the spec valid; a stubbed report has no class to supply one.
            return Query::make($this)->count('fake_report')->named($name);
        }

        return $this->reports->resolve($name)->query(Query::make($this))->bindTo($this)->named($name);
    }

    public function execute(Query $query): Result
    {
        $this->executed[] = $query->toSpec();

        $name = $query->reportName();
        if ($name !== null && isset($this->reportResults[$name])) {
            return $this->reportResults[$name];
        }
        if ($this->defaultResult !== null) {
            return $this->defaultResult;
        }

        // An empty result here would be indistinguishable from "no data", the failure this
        // project exists to avoid. Make the test say what it wants.
        throw new AstrolabException('FakeAstrolab has no result for this query. Call Astrolab::fakeReport($name, $rows) or ::fakeResult($rows).');
    }

    public function export(Query $query): ExportResult
    {
        return $this->exportSpec($query->toSpec());
    }

    public function exportSpec(array $spec): ExportResult
    {
        $this->executed[] = $spec;
        $output = $spec['output'] ?? ['filename' => '', 'format' => ''];

        return new ExportResult($output['filename'], $output['format']);
    }

    public function flush(): void
    {
        // Events stay recorded so assertions can read them after the "request" ends.
    }

    // ---- stubbing -----------------------------------------------------------------------------

    /**
     * Stub the result of a named report.
     *
     * @param  iterable<array<string, mixed>>|Result  $rows
     */
    public function fakeReport(string $name, iterable|Result $rows): self
    {
        $this->reportResults[str_replace('-', '_', $name)] = $rows instanceof Result ? $rows : Result::fromRows($rows);

        return $this;
    }

    /**
     * Stub the result of every query that has no report-specific stub.
     *
     * @param  iterable<array<string, mixed>>|Result  $rows
     */
    public function fakeResult(iterable|Result $rows): self
    {
        $this->defaultResult = $rows instanceof Result ? $rows : Result::fromRows($rows);

        return $this;
    }

    /**
     * Stub every answer about log entries, in the engine's shape: `entries`, `groups`, `next`,
     * `complete`, `reached`. What is left out is empty, and complete.
     *
     * @param  array<string, mixed>  $answer
     */
    public function fakeEntries(array $answer): self
    {
        $this->entriesResult = Entries::fromArray($answer + ['source' => 'fake', 'parser' => 'laravel', 'complete' => true]);

        return $this;
    }

    // ---- inspection ---------------------------------------------------------------------------

    /**
     * Tracked events: `event`, `ts`, any identity columns, and `properties`.
     *
     * @return Collection<int, array<string, mixed>>
     */
    public function tracked(): Collection
    {
        return new Collection($this->tracked);
    }

    /**
     * Specs of every query that was run.
     *
     * @return list<array<string, mixed>>
     */
    public function executedSpecs(): array
    {
        return $this->executed;
    }

    /**
     * Payloads of every question about log entries.
     *
     * @return list<array<string, mixed>>
     */
    public function askedEntries(): array
    {
        return $this->askedEntries;
    }

    // ---- assertions ---------------------------------------------------------------------------

    /**
     * Assert that `$name` was tracked, optionally with a callback over its properties (identity
     * columns such as `user_id` are included in what the callback sees).
     *
     * @param  (Closure(array<string, mixed>): bool)|null  $callback
     */
    public function assertTracked(string $name, ?Closure $callback = null): void
    {
        $matching = array_filter($this->tracked, static fn (array $e): bool => $e['event'] === $name);

        Assert::assertNotEmpty(
            $matching,
            sprintf('Expected "%s" to be tracked, but it was not. Tracked: %s.', $name, $this->summary()),
        );

        if ($callback === null) {
            return;
        }

        $passes = array_filter($matching, static fn (array $e): bool => (bool) $callback(self::view($e)));
        Assert::assertNotEmpty(
            $passes,
            sprintf('"%s" was tracked %d time(s), but no occurrence matched the callback.', $name, count($matching)),
        );
    }

    public function assertNotTracked(string $name): void
    {
        $matching = array_filter($this->tracked, static fn (array $e): bool => $e['event'] === $name);

        Assert::assertEmpty($matching, sprintf('Expected "%s" not to be tracked, but it was %d time(s).', $name, count($matching)));
    }

    public function assertNothingTracked(): void
    {
        Assert::assertEmpty($this->tracked, sprintf('Expected nothing to be tracked, but got: %s.', $this->summary()));
    }

    public function assertTrackedCount(int $expected, ?string $name = null): void
    {
        $count = $name === null
            ? count($this->tracked)
            : count(array_filter($this->tracked, static fn (array $e): bool => $e['event'] === $name));

        Assert::assertSame($expected, $count, sprintf('Expected %d tracked event(s)%s, got %d.', $expected, $name === null ? '' : ' named "'.$name.'"', $count));
    }

    // ---------------------------------------------------------------------------------------------

    /**
     * @param  array<string, mixed>  $event
     * @return array<string, mixed>
     */
    private static function view(array $event): array
    {
        $identity = array_intersect_key($event, array_flip(['user_id', 'session_id', 'anon_id']));

        return $identity + (array) ($event['properties'] ?? []);
    }

    private function summary(): string
    {
        if ($this->tracked === []) {
            return '(nothing)';
        }

        return implode(', ', array_map(static fn (array $e): string => (string) $e['event'], $this->tracked));
    }
}
