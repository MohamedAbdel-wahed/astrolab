<?php

declare(strict_types=1);

namespace Astrolab\Support;

use Astrolab\Exceptions\ConfigurationError;

/**
 * Typed, read-only view of `config/astrolab.php`. Config is the only place a path, a limit or an
 * allowlist is named (docs/configuration.md); callers cannot influence any of it.
 */
final class Settings
{
    /** @var array<string, mixed> */
    private readonly array $config;

    /**
     * @param  array<string, mixed>  $config  The `astrolab` config array.
     * @param  string  $basePath  Relative paths in config are resolved against this.
     */
    public function __construct(
        array $config,
        private readonly string $basePath = '',
    ) {
        $this->config = self::withNginx($config);
    }

    /**
     * `astrolab:nginx` keeps one path in .env; here it becomes a source like the others. One that is
     * written out under `sources` counts instead.
     *
     * @param  array<string, mixed>  $config
     * @return array<string, mixed>
     */
    private static function withNginx(array $config): array
    {
        $file = $config['dashboard']['nginx_log'] ?? null;
        $sources = $config['sources'] ?? [];
        if (! is_string($file) || ! Nginx::isFile($file) || ! is_array($sources)
            || in_array('nginx_error', array_column(array_filter($sources, is_array(...)), 'parser'), true) || isset($sources['nginx_error'])) {
            return $config;
        }
        $zone = $config['dashboard']['nginx_timezone'] ?? null;
        $config['sources'] = $sources + ['nginx_error' => [
            'kind' => 'logs',
            'parser' => 'nginx_error',
            'base_dir' => dirname($file),
            'glob' => basename($file).'*',
            'timezone' => is_string($zone) && $zone !== '' ? $zone : 'UTC',
        ]];

        return $config;
    }

    /** @return array<string, mixed> */
    public function all(): array
    {
        return $this->config;
    }

    public function get(string $key, mixed $default = null): mixed
    {
        $value = $this->config;
        foreach (explode('.', $key) as $segment) {
            if (! is_array($value) || ! array_key_exists($segment, $value)) {
                return $default;
            }
            $value = $value[$segment];
        }

        return $value;
    }

    /**
     * A switch. An environment file gives strings, so "off", "no" and "0" are off here; anything
     * that is not a yes or a no keeps the default.
     */
    public function flag(string $key, bool $default): bool
    {
        return filter_var($this->get($key, $default), FILTER_VALIDATE_BOOL, FILTER_NULL_ON_FAILURE) ?? $default;
    }

    /** The main switch, `ASTROLAB_ENABLED`. */
    public function enabled(): bool
    {
        return $this->flag('enabled', true);
    }

    public function dashboardEnabled(): bool
    {
        return $this->enabled() && $this->flag('dashboard.enabled', true);
    }

    /** The log pages. A config published before this switch existed has no key and means on. */
    public function logsEnabled(): bool
    {
        return $this->dashboardEnabled() && $this->flag('dashboard.logs', true);
    }

    public function scheduleEnabled(): bool
    {
        return $this->enabled() && $this->flag('schedule.enabled', false);
    }

    public function path(string $configured): string
    {
        if ($configured === '' || $configured[0] === '/' || preg_match('#^[A-Za-z]:[\\\\/]#', $configured) === 1) {
            return $configured;
        }

        return rtrim($this->basePath, '/').'/'.$configured;
    }

    public function engineMode(): string
    {
        $mode = $this->get('engine.mode', 'auto');

        return in_array($mode, ['auto', 'daemon', 'cli'], true) ? $mode : 'auto';
    }

    public function binary(): string
    {
        return $this->path((string) $this->get('engine.binary', 'storage/astrolab/bin/astrolab'));
    }

    /**
     * The mode of storage.root. With the engine inside it (the layout before 0.3.1) others may pass
     * through and look: the website often runs as another user than the one who installed, and has to
     * start the engine. Event data stays closed: the engine makes its folders 0750 and files 0640.
     */
    public function rootMode(): string
    {
        $mode = (string) $this->get('storage.dir_mode', '0750');
        $root = rtrim($this->path((string) $this->get('storage.root', 'storage/astrolab')), '/').'/';

        return preg_match('/^0?[0-7]{3}$/D', $mode) === 1 && str_starts_with($this->binary(), $root)
            ? sprintf('%04o', octdec($mode) | 0055)
            : $mode;
    }

    public function socket(): string
    {
        return $this->path((string) $this->get('engine.socket', 'storage/astrolab/astrolab.sock'));
    }

    /**
     * The engine's own configuration file (`astrolab.toml`), written by `astrolab:install` and
     * handed to the binary as `--config`. The path is returned whether or not the file exists;
     * callers decide what a missing file means (`astrolab:doctor` reports it).
     */
    public function configPath(): string
    {
        return $this->path((string) $this->get('engine.config', 'storage/astrolab/astrolab.toml'));
    }

    public function connectTimeoutMs(): int
    {
        return max(1, (int) $this->get('engine.connect_timeout_ms', 250));
    }

    /** Client-side wait for an answer: the engine's own timeout plus a second of grace. */
    public function readTimeoutMs(): int
    {
        return max(1, (int) $this->get('limits.timeout_ms', 5_000)) + 1_000;
    }

    /** Client-side wait for compact, aggregate and prune, which the engine does not time out. */
    public function maintenanceTimeoutMs(): int
    {
        return max(1, (int) $this->get('engine.maintenance_timeout_ms', 3_600_000));
    }

    /**
     * The retention `prune` sends so the engine can refuse to delete by a different one. The keys
     * and defaults are those {@see EngineConfig} writes to astrolab.toml.
     *
     * @return array{retention_days_raw: int, retention_days_parquet: int}
     */
    public function retentionDays(): array
    {
        $days = [];
        foreach (['retention_days_raw' => 14, 'retention_days_parquet' => 400] as $key => $default) {
            $value = $this->get('storage.'.$key, $default);
            if (is_string($value) && preg_match('/^[1-9][0-9]*$/D', $value) === 1) {
                $value = (int) $value;
            }
            if (! is_int($value) || $value < 1) {
                throw new ConfigurationError(sprintf('astrolab.storage.%s must be a positive integer. Nothing was sent and nothing was deleted.', $key));
            }
            $days[$key] = $value;
        }

        return $days;
    }

    public function maxResponseBytes(): int
    {
        return max(1, (int) $this->get('limits.max_response_bytes', 8_388_608));
    }

    public function defaultCacheTtl(): int
    {
        return max(0, (int) $this->get('cache.default_ttl', 0));
    }

    public function cacheKeyPrefix(): string
    {
        return (string) $this->get('cache.key_prefix', 'astrolab');
    }

    public function reportsPath(): string
    {
        return $this->path((string) $this->get('reports.path', 'app/Reports'));
    }

    public function autoDiscoverReports(): bool
    {
        return (bool) $this->get('reports.auto_discover', true);
    }

    /**
     * Money fields declared on any event source (`sources.<name>.money.<field>`). `track()` checks
     * these locally so a float for money fails at the call site, not at request end.
     *
     * @return list<string>
     */
    public function moneyFields(): array
    {
        $fields = [];
        $sources = $this->get('sources', []);
        if (is_array($sources)) {
            foreach ($sources as $source) {
                if (is_array($source) && ($source['kind'] ?? null) === 'events' && isset($source['money']) && is_array($source['money'])) {
                    foreach (array_keys($source['money']) as $field) {
                        $fields[(string) $field] = true;
                    }
                }
            }
        }

        return array_keys($fields);
    }

    /** `logs`, `events` or null when the name is not a declared source. */
    public function sourceKind(string $name): ?string
    {
        $sources = $this->config['sources'] ?? null;
        $kind = is_array($sources) && is_array($sources[$name] ?? null) ? ($sources[$name]['kind'] ?? null) : null;

        return is_string($kind) ? $kind : null;
    }
}
