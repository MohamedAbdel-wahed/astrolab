<?php

declare(strict_types=1);

namespace Astrolab\Commands;

use Astrolab\Exceptions\ConfigurationError;
use Astrolab\Support\EngineConfig;
use Astrolab\Support\Quiet;
use Astrolab\Support\Settings;
use Illuminate\Console\Command;
use Illuminate\Support\ServiceProvider;

final class InstallCommand extends Command
{
    protected $signature = 'astrolab:install {--force : Overwrite an existing config/astrolab.php} {--no-publish : Skip publishing config/astrolab.php} {--engine-config : Only regenerate astrolab.toml from config/astrolab.php; publishes and overwrites nothing else}';

    protected $description = 'Publish config/astrolab.php, write astrolab.toml for the engine, create storage/astrolab/, and verify the engine binary.';

    public function handle(Settings $settings): int
    {
        if ($this->option('engine-config')) {
            $this->openEngine($settings);

            return $this->writeEngineConfig($settings, overwrite: true) ? self::SUCCESS : self::FAILURE;
        }

        if (! $this->option('no-publish')) {
            $this->call('vendor:publish', ['--tag' => 'astrolab-config'] + ($this->option('force') ? ['--force' => true] : []));
        }

        $this->publishProvider();

        // A config published by 0.1 says so, from before there was a dashboard.
        if ($settings->enabled() && ! $settings->dashboardEnabled()) {
            $this->components->warn("The dashboard is off: 'dashboard' => ['enabled' => false] in config/astrolab.php, or ASTROLAB_DASHBOARD_ENABLED.");
        }

        $failed = false;

        // Storage: created with an explicit mode AND chmod, never by changing the process umask
        // (umask is process-global; decision A14).
        $root = $settings->path((string) $settings->get('storage.root', 'storage/astrolab'));
        $mode = $this->mode((string) $settings->get('storage.dir_mode', '0750'));
        // The website is often another user than the one installing. What it only reads and runs is
        // open to it; where it writes events it makes itself, if the folder above is shared with it.
        $dirs = [];
        if (is_dir($root) || $this->isWithin($root, $settings->binary()) || ! $this->isShared(dirname($root))) {
            $dirs[$root] = $this->mode($settings->rootMode());
            $dirs[$settings->path((string) $settings->get('storage.export_dir', $root.'/exports'))] = $mode;
        }
        $home = $settings->path('storage/astrolab');
        // The binary's directory is Astrolab's own only inside the storage root. Elsewhere it may
        // be one like /usr/local/bin, whose permissions are not ours to change.
        $binaryDir = dirname($settings->binary());
        foreach ([$home, $binaryDir] as $dir) {
            if ($this->isWithin($root, $binaryDir) && $dir === $binaryDir || $this->isWithin($home, $binaryDir)) {
                $dirs[$dir] = $mode | 0055;
            }
        }
        if ($this->isWithin($home, dirname($settings->configPath()))) {
            $dirs[$home] ??= $mode | 0055;
        }
        foreach ($dirs as $dir => $mode) {
            if (! is_dir($dir) && ! Quiet::call(static fn () => mkdir($dir, $mode, true)) && ! is_dir($dir)) {
                $this->components->error('Could not create a storage directory.');
                $failed = true;

                continue;
            }
            Quiet::call(static fn () => chmod($dir, $mode));
        }

        $this->keepOutOfGit($settings, [...array_keys($dirs), $settings->binary(), $settings->configPath()]);

        if ($this->isUnderPublic($root)) {
            $this->components->error('storage.root resolves under the public directory. Move it: it holds raw event data.');
            $failed = true;
        } else {
            $this->components->info('Storage directories ready.');
        }

        $failed = ! $this->writeEngineConfig($settings, overwrite: (bool) $this->option('force')) || $failed;
        $failed = ! $this->verifyBinary($settings) || $failed;

        return $failed ? self::FAILURE : self::SUCCESS;
    }

    /**
     * The application's own provider, where it says who may open the dashboard. Written and
     * registered once: a file that exists is never touched, not even with --force.
     */
    private function publishProvider(): void
    {
        $file = $this->laravel->path('Providers/AstrolabServiceProvider.php');
        if ($this->option('no-publish') || is_file($file)) {
            return;
        }

        $this->callSilently('vendor:publish', ['--tag' => 'astrolab-provider']);
        if (! is_file($file)) {
            $this->components->warn('Could not write app/Providers/AstrolabServiceProvider.php: outside APP_ENV=local nobody can open the dashboard.');

            return;
        }

        // The stub says App; an application may be called something else.
        $namespace = trim($this->laravel->getNamespace(), '\\');
        if ($namespace !== 'App') {
            file_put_contents($file, str_replace('namespace App\\Providers;', 'namespace '.$namespace.'\\Providers;', (string) file_get_contents($file)));
        }

        $class = $namespace.'\\Providers\\AstrolabServiceProvider';
        ServiceProvider::addProviderToBootstrapFile($class)
            ? $this->components->info('app/Providers/AstrolabServiceProvider.php says who may open the dashboard.')
            : $this->components->warn('Add '.$class.'::class to bootstrap/providers.php: it says who may open the dashboard.');
    }

    /**
     * storage/astrolab holds the engine binary and raw data, which a fresh application's git would
     * commit. A `.gitignore` there stops that; one that exists is never touched, and nothing is
     * written when no configured path is in that directory.
     *
     * @param  list<string>  $paths  what is configured
     */
    private function keepOutOfGit(Settings $settings, array $paths): void
    {
        $home = $settings->path('storage/astrolab');
        if (! is_dir($home) || array_filter($paths, fn (string $path): bool => $this->isWithin($home, $path)) === []) {
            return;
        }
        $file = $home.'/.gitignore';
        // Mode x: only if there is nothing under that name.
        $handle = Quiet::call(static fn () => fopen($file, 'x'));
        if (is_resource($handle)) {
            fwrite($handle, "*\n!.gitignore\n");
            fclose($handle);
        } elseif (! file_exists($file)) {
            $this->components->warn('Could not write storage/astrolab/.gitignore: keep that directory out of git.');
        }
    }

    /**
     * Writes `astrolab.toml` from `config/astrolab.php`, so the engine and this adapter read the
     * same limits, paths and money declarations instead of each applying its own defaults.
     *
     * An existing file is NEVER overwritten without `--engine-config` or `--force`: an operator may have hand-tuned
     * it, and silently replacing it would change the limits in force without saying so.
     */
    private function writeEngineConfig(Settings $settings, bool $overwrite): bool
    {
        $path = $settings->configPath();

        if ($this->isUnderPublic(dirname($path)) || $this->isUnderPublic($path)) {
            $this->components->error('astrolab.engine.config resolves under the public directory. Move it: it names every path and limit.');

            return false;
        }

        if (is_file($path) && ! $overwrite) {
            $this->components->warn(sprintf('%s exists and was kept. Re-run with --engine-config to regenerate it from config/astrolab.php.', basename($path)));

            return true;
        }

        try {
            $rendered = EngineConfig::render($settings);
        } catch (ConfigurationError $e) {
            $this->components->error($e->getMessage());

            return false;
        }

        $dir = dirname($path);
        $dirMode = $this->mode((string) $settings->get('storage.dir_mode', '0750')) | 0055;
        if (! is_dir($dir) && ! Quiet::call(static fn () => mkdir($dir, $dirMode, true)) && ! is_dir($dir)) {
            $this->components->error('Could not create the directory for astrolab.toml.');

            return false;
        }

        // Written through a temporary file in the SAME directory and renamed, so a reader (the
        // daemon, a concurrent CLI call) never sees a half-written configuration. The mode is set
        // before the rename, so the file is never world-readable even briefly.
        // Readable by the website too, whoever installs: it names paths and limits, and no secret.
        $mode = $this->mode((string) $settings->get('storage.file_mode', '0640'), 0640) | 0044;
        $temp = $path.'.tmp-'.getmypid();
        $written = Quiet::call(static fn () => file_put_contents($temp, $rendered, LOCK_EX));
        if ($written === false || $written !== strlen($rendered)) {
            Quiet::call(static fn () => unlink($temp));
            $this->components->error('Could not write astrolab.toml.');

            return false;
        }
        Quiet::call(static fn () => chmod($temp, $mode));
        if (Quiet::call(static fn () => rename($temp, $path)) !== true) {
            Quiet::call(static fn () => unlink($temp));
            $this->components->error('Could not write astrolab.toml.');

            return false;
        }

        $this->components->info(sprintf('Engine configuration written to %s.', $path));

        return true;
    }

    private function verifyBinary(Settings $settings): bool
    {
        $binary = $settings->binary();
        if (! is_file($binary) || ! is_executable($binary)) {
            $this->components->error(sprintf(
                'Engine binary not found or not executable (astrolab.engine.binary). Install engine v%s, then re-run.',
                (string) $settings->get('engine.version', '?'),
            ));

            return false;
        }

        $expected = $settings->get('engine.sha256');
        if (! is_string($expected) || $expected === '') {
            $this->components->warn('astrolab.engine.sha256 is not set: the binary was found but its integrity is unverified.');

            return true;
        }

        $actual = hash_file('sha256', $binary);
        if ($actual === false || ! hash_equals(strtolower($expected), $actual)) {
            $this->components->error('Engine binary SHA-256 does not match astrolab.engine.sha256. Refusing to trust it.');

            return false;
        }

        $this->components->info('Engine binary found and SHA-256 verified.');

        return true;
    }

    /** An installation from before 0.3.1 kept the website out, unless it ran as the user who installed. */
    private function openEngine(Settings $settings): void
    {
        $home = $settings->path('storage/astrolab');
        $binaryDir = dirname($settings->binary());
        if ($this->isWithin($home, $binaryDir)) {
            foreach ([$home, $binaryDir] as $dir) {
                Quiet::call(static fn () => chmod($dir, (fileperms($dir) & 0777) | 0055));
            }
        }
    }

    /** Whether other users than its owner write in this folder, as in Laravel's storage on a server. */
    private function isShared(string $dir): bool
    {
        $stat = Quiet::call(static fn () => stat($dir));

        return is_array($stat) && (($stat['mode'] & 0022) !== 0 || (function_exists('posix_geteuid') && $stat['uid'] !== posix_geteuid()));
    }

    private function mode(string $octal, int $fallback = 0750): int
    {
        return preg_match('/^0?[0-7]{3}$/D', $octal) === 1 ? (int) octdec($octal) : $fallback;
    }

    /** Whether $path is $root or inside it, as written: neither has to exist. `..` never counts as inside. */
    private function isWithin(string $root, string $path): bool
    {
        return ! in_array('..', explode('/', $path), true)
            && str_starts_with(rtrim($path, '/').'/', rtrim($root, '/').'/');
    }

    private function isUnderPublic(string $path): bool
    {
        $public = realpath(public_path());
        $resolved = realpath($path);
        if ($public === false || $resolved === false) {
            return false;
        }

        return $resolved === $public || str_starts_with($resolved.'/', $public.'/');
    }
}
