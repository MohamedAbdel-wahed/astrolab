<?php

declare(strict_types=1);

namespace Astrolab\Support;

use Astrolab\Client\CliTransport;
use Astrolab\Client\ProcessRunner;
use Astrolab\Client\SocketTransport;
use Astrolab\Exceptions\AstrolabException;
use Astrolab\Exceptions\ReportNameCollision;
use Astrolab\Reports\ReportRegistry;
use Illuminate\Console\Scheduling\Schedule;

/**
 * The adapter-side half of `astrolab:doctor` (`docs/configuration.md`, "What doctor checks").
 * Every check really inspects something and fails loudly; none is a printed reminder.
 *
 * Checks that need the core's own view (database grants, the path-containment mechanism in force,
 * hard-link scans) are delegated to `astrolab doctor` and its output is passed through.
 */
final class Doctor
{
    /** Bytes of one log. Longer searches of it start to take seconds. */
    private const BIG = 500_000_000;

    public function __construct(
        private readonly Settings $settings,
        private readonly ReportRegistry $reports,
        private readonly ?Schedule $schedule = null,
        private readonly ?string $publicPath = null,
        private readonly bool $console = PHP_SAPI === 'cli',
        private readonly string $dailyLogs = '',
    ) {}

    /**
     * What makes Laravel write a file for each day and delete the old ones, from its logging settings.
     *
     * @param  array<array-key, mixed>  $logging
     */
    public static function dailyLogs(array $logging): string
    {
        $default = $logging['default'] ?? null;
        $channels = $default === 'stack' ? (array) ($logging['channels']['stack']['channels'] ?? []) : [$default];

        return in_array('daily', $channels, true)
            ? 'It is from before there was a file for each day'
            : ($default === 'stack' ? 'LOG_STACK' : 'LOG_CHANNEL').'=daily';
    }

    /**
     * @return list<Check>
     */
    public function run(): array
    {
        return [
            ...$this->switchedOff(),
            ...$this->binary(),
            ...$this->storage(),
            ...$this->engineConfigFile(),
            ...$this->socket(),
            ...$this->sources(),
            ...$this->limits(),
            ...$this->privacy(),
            ...$this->money(),
            ...$this->reportList(),
            ...$this->scheduler(),
            ...$this->engineDoctor(),
        ];
    }

    /** @return list<Check> */
    private function switchedOff(): array
    {
        return $this->settings->enabled()
            ? []
            : [new Check(Check::WARN, 'astrolab', 'switched off (ASTROLAB_ENABLED): events are not recorded')];
    }

    /** @return list<Check> */
    private function binary(): array
    {
        $binary = $this->settings->binary();
        if (! is_file($binary) || ! is_executable($binary)) {
            return [new Check(Check::FAIL, 'engine binary', 'missing or not executable (astrolab.engine.binary)')];
        }

        $checks = [new Check(Check::PASS, 'engine binary', 'present and executable')];

        // Version: ask the binary, compare to the pinned value. Never "whatever is installed".
        try {
            $response = (new CliTransport($binary, 5_000, $this->settings->maxResponseBytes()))->send('version', []);
            $found = $response->result['version'] ?? $response->result['engine_version'] ?? null;
            $pinned = (string) $this->settings->get('engine.version', '');
            if (! is_string($found)) {
                $checks[] = new Check(Check::WARN, 'engine version', 'the binary did not report a version');
            } elseif ($pinned !== '' && $found !== $pinned) {
                $checks[] = new Check(Check::FAIL, 'engine version', sprintf('binary is %s but astrolab.engine.version pins %s', $found, $pinned));
            } else {
                $checks[] = new Check(Check::PASS, 'engine version', $found);
            }
        } catch (AstrolabException $e) {
            $checks[] = new Check(Check::FAIL, 'engine version', 'could not run the binary: '.($e->errorCode() ?? $e::class));
        }

        $sha = $this->settings->get('engine.sha256');
        if (! is_string($sha) || $sha === '') {
            $checks[] = new Check(Check::WARN, 'engine sha256', 'astrolab.engine.sha256 is not set; integrity is unverified');
        } else {
            $actual = hash_file('sha256', $binary);
            $checks[] = $actual !== false && hash_equals(strtolower($sha), $actual)
                ? new Check(Check::PASS, 'engine sha256', 'matches')
                : new Check(Check::FAIL, 'engine sha256', 'does not match astrolab.engine.sha256');
        }

        $signature = $this->settings->get('engine.signature');
        if (is_string($signature) && $signature !== '') {
            // No release is signed yet, so one that is not set is nothing to tell.
            $checks[] = new Check(Check::WARN, 'engine signature', 'configured, but Astrolab does not check it: use cosign or minisign');
        }

        return $checks;
    }

    /** Not there, but whoever records the first event can make it: the folder above it is there. */
    private function rootIsYetToCome(): bool
    {
        $root = $this->settings->path((string) $this->settings->get('storage.root', 'storage/astrolab'));

        return ! file_exists($root) && is_dir(dirname($root));
    }

    /** @return list<Check> */
    private function storage(): array
    {
        $root = $this->settings->path((string) $this->settings->get('storage.root', 'storage/astrolab'));
        if ($this->rootIsYetToCome()) {
            return [new Check(Check::PASS, 'storage root', 'made with the first event')];
        }
        if (! is_dir($root)) {
            return [new Check(Check::FAIL, 'storage root', 'does not exist; run astrolab:install')];
        }

        if ($this->rootIsAnothers()) {
            return [new Check(Check::PASS, 'storage root', 'belongs to the user the website runs as, who alone reads it')];
        }

        $checks = [];
        if (! is_writable($root)) {
            $checks[] = new Check(Check::WARN, 'storage write', 'this user may not write in storage.root, so events are not recorded');
        }
        $expected = (int) octdec($this->settings->rootMode());
        $actual = fileperms($root) & 0777;
        $checks[] = $actual === $expected
            ? new Check(Check::PASS, 'storage mode', sprintf('%04o', $actual))
            : new Check(Check::FAIL, 'storage mode', sprintf('is %04o, expected %04o', $actual, $expected));

        $public = $this->publicPath !== null ? realpath($this->publicPath) : false;
        $resolved = realpath($root);
        $checks[] = ($public !== false && $resolved !== false && ($resolved === $public || str_starts_with($resolved.'/', $public.'/')))
            ? new Check(Check::FAIL, 'storage placement', 'storage.root resolves under the web-served public directory')
            : new Check(Check::PASS, 'storage placement', 'outside the public directory');

        return $checks;
    }

    /**
     * The engine reads `astrolab.toml`, not `config/astrolab.php`. If that file is missing or no
     * longer matches the PHP config, the engine is applying different limits from the ones this
     * application believes are in force — so it is reported rather than left silent.
     *
     * @return list<Check>
     */
    private function engineConfigFile(): array
    {
        $path = $this->settings->configPath();

        if (! is_file($path)) {
            return [new Check(Check::WARN, 'engine config', 'astrolab.toml has not been written: run astrolab:install. Until then the engine applies its own built-in defaults, not astrolab.engine/limits.')];
        }

        $found = Quiet::call(static fn () => file_get_contents($path));
        if (! is_string($found)) {
            return [new Check(Check::FAIL, 'engine config', 'astrolab.toml exists but could not be read (astrolab.engine.config)')];
        }

        try {
            $expected = EngineConfig::render($this->settings);
        } catch (AstrolabException $e) {
            return [new Check(Check::FAIL, 'engine config', $e->getMessage())];
        }

        if ($found !== $expected) {
            return [new Check(Check::WARN, 'engine config', 'astrolab.toml no longer matches config/astrolab.php: re-run astrolab:install --engine-config (or keep the hand-edited file deliberately)')];
        }

        return [new Check(Check::PASS, 'engine config', 'astrolab.toml matches config/astrolab.php')];
    }

    /** @return list<Check> */
    private function socket(): array
    {
        $mode = $this->settings->engineMode();
        if ($mode === 'cli') {
            return [new Check(Check::PASS, 'daemon socket', 'not used (engine.mode = cli)')];
        }

        $path = $this->settings->socket();
        if (! file_exists($path)) {
            return [$mode === 'daemon'
                ? new Check(Check::FAIL, 'daemon socket', 'engine.mode = daemon but the socket does not exist')
                : new Check(Check::PASS, 'daemon socket', 'no daemon runs, which is fine: the engine is started when it is needed')];
        }

        $checks = [];
        if (filetype($path) !== 'socket') {
            return [new Check(Check::FAIL, 'daemon socket', 'the configured path exists but is not a socket')];
        }
        $perms = fileperms($path) & 0777;
        $checks[] = $perms === 0600
            ? new Check(Check::PASS, 'socket mode', '0600')
            : new Check(Check::FAIL, 'socket mode', sprintf('is %04o, must be 0600', $perms));

        if (function_exists('posix_geteuid')) {
            $checks[] = fileowner($path) === posix_geteuid()
                ? new Check(Check::PASS, 'socket owner', 'the app user')
                : new Check(Check::FAIL, 'socket owner', 'not owned by the user running PHP');
        }

        try {
            (new SocketTransport($path, $this->settings->connectTimeoutMs(), 2_000, $this->settings->maxResponseBytes()))->send('ping', []);
            $checks[] = new Check(Check::PASS, 'daemon ping', 'answered with a compatible protocol_version');
        } catch (AstrolabException $e) {
            $checks[] = new Check(Check::FAIL, 'daemon ping', $e->errorCode() ?? $e::class);
        }

        return $checks;
    }

    /** @return list<Check> */
    private function sources(): array
    {
        $checks = [];
        $sources = $this->settings->get('sources', []);
        foreach (is_array($sources) ? $sources : [] as $name => $source) {
            if (! is_array($source) || ! isset($source['base_dir'])) {
                continue;
            }
            $dir = $this->settings->path((string) $source['base_dir']);
            $label = 'source '.$name;

            // Added by astrolab:nginx. Whoever types a command is often not the user the website runs as.
            $other = $name === 'nginx_error' && $this->nginxIsTheWebsites();
            $file = $other ? (string) $this->settings->get('dashboard.nginx_log') : '';
            if ($other && Access::missing($file) !== null) {
                $checks[] = new Check(Check::WARN, $label, sprintf('this user may not read %s; whether the website may, its page under Logs says', $file));

                continue;
            }
            if (! is_dir($dir) || ! is_readable($dir)) {
                $checks[] = new Check(Check::FAIL, $label, 'base_dir does not exist or is not readable');

                continue;
            }

            // 4b: ownership, writability, hard links. Warnings: legitimate tools create them.
            // Another owner, or a group that may write, is how Laravel's own storage/logs is set up on most servers.
            if ((fileperms($dir) & 0002) !== 0) {
                $checks[] = new Check(Check::WARN, $label.' permissions', 'any user of the server may write in base_dir');
            }
            $links = 0;
            $closed = [];
            $big = [];
            foreach (new \FilesystemIterator($dir, \FilesystemIterator::SKIP_DOTS) as $i => $file) {
                if ($i >= 10_000) {
                    break;
                }
                $stat = Quiet::call(static fn () => stat($file->getPathname()));
                if ($stat !== false && $stat['nlink'] > 1 && $file->isFile()) {
                    $links++;
                }
                if (fnmatch((string) ($source['glob'] ?? '*'), $file->getFilename()) && ! preg_match('/\.(gz|bz2|xz|zst)$/D', $file->getFilename()) && $file->isFile() && ! $file->isReadable()) {
                    $closed[] = $file->getPathname();
                }
                // A file for each day is closed by its date; this one only grows.
                if (($source['parser'] ?? null) === 'laravel' && $stat !== false && $stat['size'] >= self::BIG && preg_match('/^[\w-]+\.log$/D', $file->getFilename()) === 1 && preg_match('/\d{4}-\d\d-\d\d/', $file->getFilename()) !== 1) {
                    $big[] = [$file->getPathname(), $stat['size']];
                }
            }
            foreach ($big as [$path, $size]) {
                $checks[] = new Check(Check::WARN, $label.' size', sprintf('%s is %.1f GB. %s', $path, $size / 1_000_000_000, $this->dailyLogs));
            }
            $checks[] = $closed === []
                ? new Check(Check::PASS, $label, 'base_dir readable')
                : new Check(Check::FAIL, $label, $this->closed($closed, $dir, $source));
            if ($links > 0) {
                $checks[] = new Check(Check::WARN, $label.' hard links', sprintf('%d file(s) have a link count above 1 (documented limitation, A19)', $links));
            }
        }

        return $checks;
    }

    /**
     * Files the source needs and this user may not read, with the command that allows it.
     *
     * @param  non-empty-list<string>  $files
     * @param  array<array-key, mixed>  $source
     */
    private function closed(array $files, string $dir, array $source): string
    {
        sort($files);
        $more = count($files) - 1;
        $start = rtrim((string) ($source['glob'] ?? '*'), '*');
        $allow = Access::allow($files, null, strpbrk($start, '*?[') === false ? dirname($files[0]).'/'.$start : null);

        $why = sprintf('the user %s may not read %s%s.', $allow['user'], $files[0], $more > 0 ? " and $more more" : '');
        if (($source['parser'] ?? null) === 'nginx_error') {
            return $why.' Run: php artisan astrolab:nginx '.rtrim($dir, '/')."/$start --user=".$allow['user'];
        }

        return $why.' Run: '.$allow['run'].' For files made there later: '.$allow['keep'];
    }

    /** @return list<Check> */
    private function limits(): array
    {
        $limits = $this->settings->get('limits', []);
        $limits = is_array($limits) ? $limits : [];
        $checks = [];

        if (isset($limits['max_result_rows'], $limits['max_rows_scanned']) && $limits['max_result_rows'] > $limits['max_rows_scanned']) {
            $checks[] = new Check(Check::FAIL, 'limits', 'max_result_rows exceeds max_rows_scanned');
        } else {
            $checks[] = new Check(Check::PASS, 'limits', 'internally consistent');
        }

        if (isset($limits['max_concurrent_queries'], $limits['max_memory_mb'])) {
            $checks[] = new Check(Check::PASS, 'limits memory ceiling', sprintf(
                'up to %d MiB (max_concurrent_queries x max_memory_mb): size it against host RAM',
                $limits['max_concurrent_queries'] * $limits['max_memory_mb'],
            ));
        }

        return $checks;
    }

    /** @return list<Check> */
    private function privacy(): array
    {
        if ($this->settings->get('ingest.privacy.ip_strategy') !== 'hash') {
            return [new Check(Check::PASS, 'hash key', 'not needed (ip_strategy is not "hash")')];
        }
        $env = (string) $this->settings->get('ingest.privacy.hash_key_env', 'ASTROLAB_HASH_KEY');
        $value = getenv($env);

        return [$value !== false && $value !== ''
            ? new Check(Check::PASS, 'hash key', $env.' is set')
            : new Check(Check::FAIL, 'hash key', sprintf('ip_strategy = "hash" but %s is not set; a bare hash of an IPv4 is trivially reversible', $env))];
    }

    /** @return list<Check> */
    private function money(): array
    {
        $checks = [];
        $sources = $this->settings->get('sources', []);
        foreach (is_array($sources) ? $sources : [] as $name => $source) {
            foreach (is_array($source) && is_array($source['money'] ?? null) ? $source['money'] : [] as $field => $declared) {
                $checks[] = new Check(Check::PASS, 'money '.$name.'.'.$field, sprintf(
                    '%s, scale %s (integer minor units)',
                    $declared['currency'] ?? '?',
                    $declared['scale'] ?? '?',
                ));
            }
        }

        return $checks;
    }

    /** @return list<Check> */
    private function reportList(): array
    {
        try {
            $map = $this->reports->refresh();
        } catch (ReportNameCollision $e) {
            return [new Check(Check::FAIL, 'reports', $e->getMessage())];
        }

        $checks = [$map === []
            ? new Check(Check::PASS, 'reports', 'none yet; php artisan astrolab:make-report makes the first')
            : new Check(Check::PASS, 'reports', implode(', ', array_keys($map)))];

        foreach ($this->reports->skipped() as $skipped) {
            $checks[] = new Check(Check::WARN, 'reports skipped', $skipped);
        }

        return $checks;
    }

    /** @return list<Check> */
    private function scheduler(): array
    {
        if (! $this->settings->scheduleEnabled()) {
            return [new Check(Check::PASS, 'scheduler', 'off, the default: nothing is compacted or pruned unless you run it (astrolab.schedule.enabled)')];
        }

        if ($this->schedule === null) {
            return [new Check(Check::WARN, 'scheduler', 'no scheduler available to inspect')];
        }

        $registered = array_map(static fn ($event): string => (string) ($event->command ?? ''), $this->schedule->events());
        $checks = [];
        foreach (['astrolab:compact', 'astrolab:prune'] as $command) {
            $found = false;
            foreach ($registered as $entry) {
                $found = $found || str_contains($entry, $command);
            }
            $checks[] = $found
                ? new Check(Check::PASS, 'schedule '.$command, 'registered')
                : new Check(Check::WARN, 'schedule '.$command, 'enabled but not registered with the scheduler');
        }

        return $checks;
    }

    /**
     * The core's own checks (database grants, path containment mechanism, link counts): run
     * `astrolab doctor` and pass its output through. A non-zero exit is a FAIL.
     *
     * @return list<Check>
     */
    private function engineDoctor(): array
    {
        $binary = $this->settings->binary();
        if (! is_file($binary) || ! is_executable($binary)) {
            return [new Check(Check::FAIL, 'engine doctor', 'cannot run: no engine binary')];
        }

        // Named, as for every query: without it the engine looks in the working directory, which for
        // a web request is the document root, and checks its built-in defaults instead.
        $config = is_file($this->settings->configPath()) ? ['--config', $this->settings->configPath()] : [];

        try {
            [$exit, $stdout] = ProcessRunner::run([$binary, 'doctor', ...$config], '', 30_000, 1_048_576);
        } catch (AstrolabException $e) {
            return [new Check(Check::FAIL, 'engine doctor', $e->errorCode() ?? $e::class)];
        }

        $text = trim($stdout);
        [$text, $failures] = $this->withoutWhatIsMeant($text);
        $exit = $failures === 0 ? 0 : $exit;
        // Said by every installation, with nothing to do about it; its last line counted them.
        $text = trim((string) preg_replace('/^(?:\[WARN\] \S+ +(?:engine\.signature is not set|no daemon socket exists).*|\d+ failed, \d+ warnings)(?:\R|\z)/m', '', $text));

        return [new Check($exit === 0 ? Check::PASS : Check::FAIL, 'engine doctor', $text === '' ? 'exit '.$exit : $text)];
    }

    /**
     * The engine knows one mode for every folder and calls a missing one a failure. Here storage.root
     * may be open for reading (Settings::rootMode) or not be there before the first event.
     *
     * @return array{0: string, 1: int} the other lines, and how many of them are failures
     */
    private function withoutWhatIsMeant(string $text): array
    {
        // Made with the first export.
        $meant = ['storage\.export_dir does not exist'];
        if ($this->nginxIsTheWebsites()) {
            $meant[] = 'source nginx_error: .*';
        }
        if ($this->rootIsYetToCome()) {
            array_push($meant, 'storage\.root does not exist', 'source events: IO failure for source events');
        } elseif ($this->rootIsAnothers()) {
            array_push($meant, 'storage\.\w+ .*', 'source events: .*');
        } elseif ($this->storageModeIsRight()) {
            $meant[] = 'storage\.root has mode \d+, configured \d+';
        }
        $all = explode("\n", $text);
        $lines = (array) preg_grep('/^\[(?:FAIL|WARN)\] \S+ +('.implode('|', $meant).')$/', $all, PREG_GREP_INVERT);
        if (count($lines) === count($all)) {
            return [$text, 1];
        }
        // Its last line counts them all, which is no longer right.
        $lines = (array) preg_grep('/^\d+ failed, \d+ warnings$/', $lines, PREG_GREP_INVERT);

        return [implode("\n", $lines), count((array) preg_grep('/^\[FAIL\]/', $lines))];
    }

    private function nginxIsTheWebsites(): bool
    {
        return $this->console && is_string($this->settings->get('dashboard.nginx_log')) && $this->settings->get('dashboard.nginx_log') !== '';
    }

    /** Closed to this user: the website made it with its first event, and this is the one who installed. */
    private function rootIsAnothers(): bool
    {
        $root = $this->settings->path((string) $this->settings->get('storage.root', 'storage/astrolab'));

        return is_dir($root) && ! is_readable($root);
    }

    private function storageModeIsRight(): bool
    {
        $root = $this->settings->path((string) $this->settings->get('storage.root', 'storage/astrolab'));

        return is_dir($root) && (fileperms($root) & 0777) === (int) octdec($this->settings->rootMode());
    }
}
