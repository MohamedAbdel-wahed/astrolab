<?php

declare(strict_types=1);

namespace Astrolab;

use Astrolab\Client\Protocol;
use Astrolab\Client\Transport;
use Astrolab\Contracts\AstrolabClient;
use Astrolab\Exceptions\AstrolabException;
use Astrolab\Exceptions\EngineError;
use Astrolab\Exceptions\NewerEngineRequired;
use Astrolab\Exceptions\ProtocolError;
use Astrolab\Reports\ReportRegistry;
use Astrolab\Support\EventBuffer;
use Astrolab\Support\EventNormalizer;
use Astrolab\Support\Json;
use Astrolab\Support\Name;
use Astrolab\Support\Settings;
use Psr\Log\LoggerInterface;
use Throwable;

/**
 * The real client. It builds specs, buffers events, and moves frames. It contains no query engine
 * and no redaction: those live in the core, behind the transport.
 */
final class Astrolab implements AstrolabClient
{
    private readonly EventBuffer $buffer;

    /** @var list<string> */
    private readonly array $moneyFields;

    private readonly bool $enabled;

    public function __construct(
        private readonly Transport $transport,
        private readonly Settings $settings,
        private readonly ReportRegistry $reports,
        private readonly ?LoggerInterface $logger = null,
    ) {
        $this->buffer = new EventBuffer;
        $this->moneyFields = $settings->moneyFields();
        $this->enabled = $settings->enabled();
    }

    public function track(string $name, array $properties = []): void
    {
        if (! $this->enabled) {
            return;
        }

        // Validation and an array append: no I/O, no logging, no transport (target: well under 1 ms).
        $this->buffer->add(EventNormalizer::normalize($name, $properties, $this->moneyFields));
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
        return new EntryQuery($this->readEntries(...), ['source' => Name::assert($source, 'log source')]);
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
        $report = $this->reports->resolve($name);

        return $report->query(Query::make($this))->bindTo($this)->named($name);
    }

    public function execute(Query $query): Result
    {
        if (! $query->hasCache() && ($ttl = $this->settings->defaultCacheTtl()) > 0) {
            $query = $query->cached($ttl);
        }

        $response = $this->transport->send('query', $query->toSpec());

        $result = Result::fromArray($response->result);

        return $result->withMeta($result->meta->withTransport($response->transport, $response->fallbackReason));
    }

    /** @param  array<string, mixed>  $payload */
    private function readEntries(array $payload): Entries
    {
        try {
            return Entries::fromArray($this->transport->send('entries', $payload)->result);
        } catch (EngineError $e) {
            // An older daemon does not know the op; an older binary does not know the subcommand.
            if (! in_array($e->errorCode(), ['unknown_op', 'usage_error'], true)) {
                throw $e;
            }

            throw new NewerEngineRequired(
                'Reading log entries needs a newer engine. Update the engine binary, and restart astrolab:daemon if it runs.',
                'newer_engine_required',
                previous: $e,
            );
        }
    }

    public function export(Query $query): ExportResult
    {
        return $this->exportSpec($query->toSpec());
    }

    public function exportSpec(array $spec): ExportResult
    {
        $output = $spec['output'] ?? null;
        if (($spec['spec_version'] ?? null) !== Query::SPEC_VERSION || ! is_array($output) || ! isset($output['filename'], $output['format'])) {
            throw new ProtocolError('exportSpec() needs a spec from Query::toSpec() that has an output section.');
        }

        $response = $this->transport->send('export', $spec);

        $meta = isset($response->result['meta']) && is_array($response->result['meta'])
            ? Meta::fromArray($response->result['meta'])->withTransport($response->transport, $response->fallbackReason)
            : null;

        return new ExportResult((string) $output['filename'], (string) $output['format'], $meta, $response->result);
    }

    /**
     * Send the batch. Called once per request (terminable middleware) or job. It NEVER throws: an
     * analytics failure must not break the request, and a batch that cannot be sent is dropped with
     * a warning. It is not spooled to disk: the adapter must not write unredacted events (the core
     * owns redaction), and losing analytics is recoverable where leaking PII is not.
     */
    public function flush(): void
    {
        if ($this->buffer->count() === 0) {
            return;
        }

        ['events' => $events, 'overflow' => $overflow] = $this->buffer->drain();

        if ($overflow > 0) {
            $this->warn('events exceeded the in-memory buffer cap and were dropped', $overflow);
        }

        try {
            foreach ($this->chunks($events) as $chunk) {
                try {
                    $this->reportRejected($this->transport->send('ingest', ['events' => $chunk])->result);
                } catch (Throwable $e) {
                    $this->warn('batch dropped: '.$this->describe($e), count($chunk));
                }
            }
        } catch (Throwable $e) {
            $this->warn('flush failed: '.$this->describe($e), count($events));
        }
    }

    /**
     * Split into batches that each fit one request frame. An event that alone cannot fit is
     * dropped and counted, never truncated here (truncation is the core's job).
     *
     * @param  list<array<string, mixed>>  $events
     * @return \Generator<int, list<array<string, mixed>>>
     */
    private function chunks(array $events): \Generator
    {
        $budget = Protocol::MAX_REQUEST_BYTES - 512; // envelope overhead
        $chunk = [];
        $size = 0;

        foreach ($events as $event) {
            // The core takes a map. PHP would write an empty (or 0..n keyed) array as a JSON list.
            if (array_is_list($event['properties'])) {
                $event['properties'] = (object) $event['properties'];
            }

            try {
                $bytes = strlen(Json::encode($event)) + 1;
            } catch (AstrolabException) {
                $this->warn('an event could not be encoded as JSON and was dropped', 1);

                continue;
            }
            if ($bytes > $budget) {
                $this->warn('an event larger than the 256 KiB frame cap was dropped', 1);

                continue;
            }
            if ($size + $bytes > $budget && $chunk !== []) {
                yield $chunk;
                $chunk = [];
                $size = 0;
            }
            $chunk[] = $event;
            $size += $bytes;
        }

        if ($chunk !== []) {
            yield $chunk;
        }
    }

    /**
     * One warning per batch for what the engine refused. Only codes are read from the report: its
     * messages and details are never logged.
     *
     * @param  array<mixed>  $report  The engine's ingest result.
     */
    private function reportRejected(array $report): void
    {
        $rejected = $report['rejected'] ?? null;
        if (! is_array($rejected) || $rejected === []) {
            return;
        }

        $codes = [];
        foreach ($rejected as $entry) {
            $code = $entry['error']['code'] ?? null;
            $codes[] = is_string($code) && preg_match('/^[a-z_]{1,64}$/D', $code) === 1 ? $code : 'unknown';
        }

        $this->warn('events were rejected by the engine', count($rejected), ['codes' => array_values(array_unique($codes))]);
    }

    private function describe(Throwable $e): string
    {
        // Class and code only: a message can carry paths, and nothing here may carry event data.
        return $e instanceof AstrolabException && $e->errorCode() !== null
            ? $e->errorCode().' ('.$e::class.')'
            : $e::class;
    }

    /**
     * Counts and codes only: event contents are never logged, they may be PII.
     *
     * @param  array<string, list<string>>  $context
     */
    private function warn(string $message, int $events, array $context = []): void
    {
        try {
            $this->logger?->warning('Astrolab ingest: '.$message, ['events' => $events] + $context);
        } catch (Throwable) {
            // A broken log channel must not break the request, and there is nowhere left to say so.
        }
    }

    public function pendingCount(): int
    {
        return $this->buffer->count();
    }

    public function transport(): Transport
    {
        return $this->transport;
    }

    public function settings(): Settings
    {
        return $this->settings;
    }

    public function reports(): ReportRegistry
    {
        return $this->reports;
    }
}
