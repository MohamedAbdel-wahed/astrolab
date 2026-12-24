<?php

declare(strict_types=1);

namespace Astrolab\Update;

use Astrolab\Client\CliTransport;
use Astrolab\Exceptions\AstrolabException;
use Astrolab\Support\Quiet;
use Astrolab\Support\Settings;
use RuntimeException;

/**
 * Brings the engine binary to the version the package wants, the way install.sh does it: the same
 * release files, checked against SHA256SUMS before anything is replaced.
 */
final class Engine
{
    /** Why the engine is not ours to replace; null when it is. */
    public readonly ?string $elsewhere;

    /** What the binary says it is; null when there is none or it cannot say. */
    public readonly ?string $found;

    /**
     * @param  ?string  $pin  The literal default of engine.version in the published config.
     * @param  ?string  $environmentVersion  ASTROLAB_ENGINE_VERSION.
     */
    public function __construct(
        private readonly Host $host,
        private readonly Settings $settings,
        private readonly string $basePath,
        public readonly string $wanted,
        ?string $pin,
        ?string $environmentVersion,
    ) {
        $this->found = $this->version();
        $this->elsewhere = $this->whyElsewhere($pin, $environmentVersion);
    }

    public function needsDownload(): bool
    {
        return $this->elsewhere === null && $this->found !== $this->wanted;
    }

    /**
     * Downloads, checks and puts the new binary in place, and records its checksum in `$envFile`
     * if the value there is the old binary's.
     *
     * @return array{sha: string, old: ?string, recorded: bool}
     *
     * @throws RuntimeException with the old binary still in place
     */
    public function replace(string $envFile): array
    {
        $arch = $this->host->architecture() ?? throw new RuntimeException('there is an engine for Linux on x86_64 or aarch64 only.');
        $binary = $this->settings->binary();
        $directory = dirname($binary);
        $temp = $directory.'/.download';
        $name = sprintf('astrolab-%s-linux-%s', $this->wanted, $arch);
        $url = $this->host->releaseUrl($this->wanted);

        // What an interrupted run left behind.
        $this->remove($temp);
        if (Quiet::call(static fn () => mkdir($temp, 0750, true)) !== true) {
            throw new RuntimeException('could not create '.$temp.'.');
        }

        try {
            foreach ([$name, 'SHA256SUMS'] as $file) {
                [$exit, , $errors] = $this->host->run(['curl', '-fsSL', '--retry', '2', '-o', $temp.'/'.$file, $url.'/'.$file]);
                if ($exit !== 0 || ! is_file($temp.'/'.$file)) {
                    throw new RuntimeException(trim('could not download '.$url.'/'.$file.'. '.$errors));
                }
            }

            $pattern = '/^([0-9a-f]{64})[ \t]+\*?'.preg_quote($name, '/').'$/m';
            $sha = (string) hash_file('sha256', $temp.'/'.$name);
            if (preg_match($pattern, (string) Files::read($temp.'/SHA256SUMS'), $match) !== 1 || ! hash_equals($match[1], $sha)) {
                throw new RuntimeException('the downloaded engine does not match SHA256SUMS; it was deleted.');
            }

            $old = is_file($binary) ? (string) hash_file('sha256', $binary) : null;
            if (! chmod($temp.'/'.$name, 0755)) {
                throw new RuntimeException('could not make the engine executable.');
            }

            // .env first: interrupted between the two, the next run finds the old binary, replaces
            // it, and .env is already right.
            $before = Files::read($envFile);
            $recorded = $this->record($envFile, $before, $old, $sha);
            if (Quiet::call(static fn () => rename($temp.'/'.$name, $binary)) !== true) {
                if ($recorded && $before !== null) {
                    Files::replace($envFile, $before);
                }
                throw new RuntimeException('could not put the engine at '.$binary.'.');
            }

            return ['sha' => $sha, 'old' => $old, 'recorded' => $recorded];
        } finally {
            $this->remove($temp);
        }
    }

    /** True when .env now holds `$new`. A value that is not the old binary's is somebody's choice. */
    private function record(string $envFile, ?string $text, ?string $old, string $new): bool
    {
        if ($text === null || preg_match_all('/^ASTROLAB_BINARY_SHA256=([^\r\n]*)/m', $text, $match) < 1) {
            return false;
        }

        $have = strtolower(trim((string) end($match[1]), "\"' \t"));
        if ($have === $new) {
            return true;
        }
        if ($have !== '' && $have !== $old) {
            return false;
        }

        return Files::replace($envFile, (string) preg_replace('/^ASTROLAB_BINARY_SHA256=[^\r\n]*/m', 'ASTROLAB_BINARY_SHA256='.$new, $text));
    }

    private function version(): ?string
    {
        $binary = $this->settings->binary();
        if (! is_file($binary) || ! is_executable($binary)) {
            return null;
        }

        try {
            $result = (new CliTransport($binary, 5_000, $this->settings->maxResponseBytes()))->send('version', [])->result;
        } catch (AstrolabException) {
            return null;
        }
        $version = $result['version'] ?? $result['engine_version'] ?? null;

        return is_string($version) ? $version : null;
    }

    private function whyElsewhere(?string $pin, ?string $environmentVersion): ?string
    {
        if ($environmentVersion !== null && $environmentVersion !== '') {
            return 'ASTROLAB_ENGINE_VERSION is set';
        }

        $binary = $this->settings->binary();
        $home = rtrim($this->basePath, '/').'/storage/astrolab/';
        if (! str_starts_with($binary, $home) || in_array('..', explode('/', $binary), true) || is_link($binary)) {
            return 'engine.binary is not a file of its own under storage/astrolab';
        }

        if ($pin !== null && version_compare($pin, $this->wanted, '>')) {
            return 'config/astrolab.php asks for a newer engine, '.$pin;
        }

        return null;
    }

    private function remove(string $directory): void
    {
        if (! is_dir($directory) || is_link($directory)) {
            return;
        }
        foreach (new \FilesystemIterator($directory, \FilesystemIterator::SKIP_DOTS) as $file) {
            Quiet::call(static fn () => unlink($file->getPathname()));
        }
        Quiet::call(static fn () => rmdir($directory));
    }
}
