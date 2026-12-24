<?php

declare(strict_types=1);

namespace Astrolab\Client;

use Astrolab\Exceptions\EngineUnavailable;
use Astrolab\Exceptions\ProtocolError;
use Astrolab\Exceptions\RequestTooLarge;
use Astrolab\Support\ErrorMapper;
use Astrolab\Support\Json;

/**
 * Runs the engine binary as a child process.
 *
 * Two rules, both from `docs/security-and-limits.md` section 6:
 *  - the command is an ARGUMENT ARRAY handed to proc_open, so no shell ever parses it, and
 *  - the payload goes over STDIN, so a spec (or a batch of events) never appears in `ps`,
 *    shell history or an audit log.
 */
final class CliTransport implements Transport
{
    public function __construct(
        private readonly string $binary,
        private readonly int $timeoutMs = 6_000,
        private readonly int $maxResponseBytes = 8_388_608,
        private readonly ?string $configPath = null,
        private readonly int $maintenanceTimeoutMs = 3_600_000,
    ) {}

    public function send(string $op, array $payload): Response
    {
        [$args, $stdin] = $this->commandFor($op, $payload);
        $args = $this->withConfig($args);

        if (! is_file($this->binary) || ! is_executable($this->binary)) {
            throw new EngineUnavailable('The Astrolab engine binary is missing or not executable (check astrolab.engine.binary).');
        }

        $timeoutMs = in_array($op, Protocol::MAINTENANCE, true) ? $this->maintenanceTimeoutMs : $this->timeoutMs;

        [$exit, $stdout, $stderr] = ProcessRunner::run([$this->binary, ...$args], $stdin, $timeoutMs, $this->maxResponseBytes);

        $decoded = trim($stdout) === '' ? [] : $this->decodeOutput($stdout);

        // An engine error is reported by CODE even when the exit status is non-zero.
        if (isset($decoded['error']) && is_array($decoded['error'])) {
            throw ErrorMapper::fromErrorObject($decoded['error']);
        }
        if (($decoded['ok'] ?? null) === false) {
            throw new ProtocolError('Engine reported a failure without an error object.');
        }
        if ($exit !== 0) {
            // The engine writes its failure envelope to stderr and leaves stdout empty.
            $error = $this->stderrEnvelope($stderr);
            if ($error !== null) {
                throw ErrorMapper::fromErrorObject($error);
            }

            throw new EngineUnavailable(sprintf('The Astrolab engine exited with status %d.', $exit));
        }

        // Accept either a bare `{rows, meta}` or the daemon's `{ok, result}` envelope.
        $result = isset($decoded['result']) && is_array($decoded['result']) ? $decoded['result'] : $decoded;

        if ($op === 'query' && ! isset($result['rows'], $result['meta'])) {
            throw new ProtocolError('Engine output has no "rows" and "meta".');
        }

        return new Response($result, 'cli');
    }

    /**
     * The error object of the last `{"ok":false,"error":{...}}` line on stderr. Anything else there
     * is an operator log, which may name paths, and never reaches the caller.
     *
     * @return array<mixed>|null
     */
    private function stderrEnvelope(string $stderr): ?array
    {
        foreach (array_reverse(explode("\n", $stderr)) as $line) {
            if (! str_starts_with($line, '{')) {
                continue;
            }

            try {
                $decoded = Json::decode($line);
            } catch (ProtocolError) {
                continue;
            }

            $error = $decoded['error'] ?? null;
            if (($decoded['ok'] ?? null) === false && is_array($error) && is_string($error['code'] ?? null)) {
                return $error;
            }
        }

        return null;
    }

    /**
     * The argument vector and stdin for an op. Subcommand names mirror the daemon's `op` enum.
     *
     * @param  array<mixed>  $payload
     * @return array{0: list<string>, 1: string}
     */
    private function commandFor(string $op, array $payload): array
    {
        return match ($op) {
            // A spec carrying `output` is an export; the engine decides from the spec itself.
            'query', 'export' => [['query', '--format', 'json'], Json::encode($payload)],
            'entries' => [['entries'], Json::encode($payload)],
            // One NDJSON line per event; one process per FLUSH, never per event.
            'ingest' => [['ingest'], $this->ndjson($payload)],
            'compact', 'aggregate' => [[$op], ''],
            'prune' => [$this->pruneArgs($payload), ''],
            'ping', 'version' => [['version', '--format', 'json'], ''],
            default => throw new ProtocolError(sprintf('Unknown op "%s".', $op)),
        };
    }

    /**
     * Anything but an absent or false `dry_run` asks for a dry run: the doubt never deletes. The
     * two retention flags go together or not at all.
     *
     * @param  array<mixed>  $payload
     * @return list<string>
     */
    private function pruneArgs(array $payload): array
    {
        $args = empty($payload['dry_run']) ? ['prune'] : ['prune', '--dry-run'];

        $raw = $payload['retention_days_raw'] ?? null;
        $parquet = $payload['retention_days_parquet'] ?? null;
        if ($raw === null && $parquet === null) {
            return $args;
        }
        if (! is_int($raw) || ! is_int($parquet)) {
            throw new ProtocolError('prune needs both retention values, as integers, or neither.');
        }

        return [...$args, '--retention-days-raw', (string) $raw, '--retention-days-parquet', (string) $parquet];
    }

    /**
     * Names the configuration file explicitly, so the engine never decides from its working
     * directory (which for a web request is the document root) which limits apply.
     *
     * A path that does not exist is NOT passed: the engine treats an explicit missing file as a
     * hard error, and an application that has not run `astrolab:install` yet must still work.
     * `astrolab:doctor` reports the missing file rather than leaving the divergence silent.
     *
     * @param  list<string>  $args
     * @return list<string>
     */
    private function withConfig(array $args): array
    {
        if ($this->configPath === null || $this->configPath === '' || ! is_file($this->configPath)) {
            return $args;
        }

        return [$args[0], '--config', $this->configPath, ...array_slice($args, 1)];
    }

    /**
     * @param  array<mixed>  $payload
     */
    private function ndjson(array $payload): string
    {
        $events = $payload['events'] ?? [];
        if (! is_array($events)) {
            throw new ProtocolError('ingest payload needs an "events" list.');
        }

        $lines = '';
        foreach ($events as $event) {
            $lines .= Json::encode((array) $event)."\n";
        }
        if (strlen($lines) > Protocol::MAX_REQUEST_BYTES) {
            throw new RequestTooLarge('Ingest batch exceeds the 256 KiB frame cap.');
        }

        return $lines;
    }

    /**
     * @return array<mixed>
     */
    private function decodeOutput(string $stdout): array
    {
        return Json::decode($stdout);
    }
}
