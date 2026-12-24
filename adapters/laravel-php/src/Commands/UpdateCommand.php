<?php

declare(strict_types=1);

namespace Astrolab\Commands;

use Astrolab\Support\EngineConfig;
use Astrolab\Support\Settings;
use Astrolab\Update\ConfigUpdate;
use Astrolab\Update\Engine;
use Astrolab\Update\Files;
use Astrolab\Update\Host;
use Illuminate\Console\Command;
use Illuminate\Contracts\Foundation\CachesConfiguration;
use Illuminate\Contracts\Foundation\CachesRoutes;
use Illuminate\Support\Env;
use RuntimeException;
use Symfony\Component\Console\Output\OutputInterface;

/**
 * Updates the package, then, in a new process so that the new code does it, the engine binary,
 * config/astrolab.php and astrolab.toml. Every step can be run again after an interruption.
 */
final class UpdateCommand extends Command
{
    protected $signature = 'astrolab:update
        {--yes : Do not ask}
        {--dry-run : Show what would be done and change nothing}
        {--after= : Internal: the version before the update; set by the command itself}
        {--recache : Internal: cache the configuration again at the end}';

    protected $description = 'Update Astrolab: the package, the engine binary and the configuration.';

    private Host $host;

    public function handle(Host $host): int
    {
        $this->host = $host;
        $after = $this->option('after');

        return is_string($after) && $after !== '' ? $this->finish($after) : $this->start();
    }

    /** In the running version: look, ask once, update the package. */
    private function start(): int
    {
        $pretty = (string) $this->host->installedVersion();
        if (preg_match('/^v?\d+\.\d+\.\d+$/D', $pretty) !== 1) {
            $this->components->error(sprintf("Installed version '%s' is not a release, so there is nothing to update it to. Nothing was changed.", $pretty));

            return self::FAILURE;
        }
        $installed = ltrim($pretty, 'v');

        [$exit, $stdout, $errors] = $this->host->run([...$this->composer(), 'show', '--latest', '--format=json', Host::PACKAGE]);
        $shown = json_decode((string) strstr($stdout, '{'), true);
        $latest = is_array($shown) && is_string($shown['latest'] ?? null) ? ltrim($shown['latest'], 'v') : null;
        if ($exit !== 0 || $latest === null || preg_match('/^\d+\.\d+\.\d+$/D', $latest) !== 1) {
            $this->components->error('Composer could not say which version is the newest. Nothing was changed.');
            $this->raw($errors);

            return self::FAILURE;
        }

        $newer = version_compare($latest, $installed, '>');
        $this->line('');
        $this->line('  Installed: '.$installed.'    Newest: '.$latest);
        $plan = $newer
            ? [
                sprintf('composer require %s:%s', Host::PACKAGE, $latest),
                'bring the engine binary, config/astrolab.php and astrolab.toml up to that version, then run astrolab:doctor',
            ]
            : $this->pending();

        if ($plan === []) {
            $this->components->info('Astrolab is up to date, and so are the engine and the configuration.');
            $this->leftForYou([...$this->notes(), ...$this->clearViews()]);

            return $this->artisanCommand(['astrolab:doctor']) === 0 ? self::SUCCESS : self::FAILURE;
        }

        if (! $newer) {
            $this->components->info('The package is up to date; the rest is not.');
        }
        $this->line('  This will:');
        foreach ($plan as $step) {
            $this->line('    - '.$step);
        }
        $this->line('');

        if ($this->option('dry-run')) {
            $this->components->info('Dry run: nothing was changed.');

            return self::SUCCESS;
        }
        if (! $this->option('yes')) {
            if (! $this->input->isInteractive() || ! $this->host->hasTerminal()) {
                $this->components->warn('There is no terminal to ask on. Run it again with --yes. Nothing was changed.');

                return self::FAILURE;
            }
            if (! $this->confirm('Update now?', true)) {
                $this->line('  Nothing was changed.');

                return self::FAILURE;
            }
        }

        // A cached configuration would hide .env and the new config from the next process.
        $recache = $this->laravel instanceof CachesConfiguration && $this->laravel->configurationIsCached();
        if ($recache && $this->artisanCommand(['config:clear']) !== 0) {
            $this->components->error('Could not clear the cached configuration. Nothing else was changed.');

            return self::FAILURE;
        }

        if ($newer && ! $this->requirePackage($latest)) {
            if ($recache) {
                $this->artisanCommand(['config:cache']);
            }

            return self::FAILURE;
        }

        return $this->artisanCommand(['astrolab:update', '--after='.$installed, ...($recache ? ['--recache'] : [])]) === 0
            ? self::SUCCESS
            : self::FAILURE;
    }

    /** Composer changes nothing it cannot finish, or the two files are put back. */
    private function requirePackage(string $version): bool
    {
        $files = [];
        foreach (['composer.json', 'composer.lock'] as $name) {
            $files[$this->laravel->basePath($name)] = Files::read($this->laravel->basePath($name));
        }
        $manifest = json_decode((string) $files[$this->laravel->basePath('composer.json')], true);

        $this->line('  Running composer; this can take a minute.');
        [$exit, , $errors] = $this->host->run([
            ...$this->composer(), 'require', Host::PACKAGE.':'.$version,
            ...(isset($manifest['require-dev'][Host::PACKAGE]) ? ['--dev'] : []),
        ]);
        if ($exit === 0) {
            return true;
        }

        $this->components->error('Composer did not update the package. This is what it said:');
        $this->raw($errors);

        // Composer usually restores them itself; a failed script after installing does not.
        $restored = false;
        foreach ($files as $path => $before) {
            if ($before !== null && Files::read($path) !== $before) {
                $restored = Files::replace($path, $before) || $restored;
            }
        }
        if ($restored && $this->host->run([...$this->composer(), 'install'])[0] !== 0) {
            $this->components->error('composer.json and composer.lock are back; run composer install to restore vendor/.');
        } else {
            $this->line('  Everything is as it was.');
        }

        return false;
    }

    /**
     * What the installed version still lacks, for an application whose package is current.
     *
     * @return list<string>
     */
    private function pending(): array
    {
        $engine = $this->engine();
        $pending = [];
        if ($engine->needsDownload()) {
            $pending[] = sprintf('download engine %s (now: %s)', $engine->wanted, $engine->found ?? 'none');
        }
        $config = ConfigUpdate::plan($this->configFile(), $this->host->packageConfig(), $engine->elsewhere === null ? $engine->wanted : null);
        if ($config->added !== []) {
            $pending[] = 'config/astrolab.php: '.implode(', ', $config->added);
        }
        $settings = $this->laravel->make(Settings::class);
        if (Files::read($settings->configPath()) !== EngineConfig::render($settings)) {
            $pending[] = 'write astrolab.toml again';
        }

        return $pending;
    }

    /**
     * What is not as this version wants it and is not ours to change.
     *
     * @return list<string>
     */
    private function notes(): array
    {
        $engine = $this->engine();
        $config = ConfigUpdate::plan($this->configFile(), $this->host->packageConfig(), null);

        return [...($engine->elsewhere !== null && $engine->found !== $engine->wanted ? [$this->engineElsewhere($engine)] : []), ...$config->left];
    }

    private function engineElsewhere(Engine $engine): string
    {
        return sprintf(
            'This version wants engine %s (yours: %s). It was not touched, because %s: put %s where engine.binary points and set ASTROLAB_ENGINE_VERSION=%s.',
            $engine->wanted, $engine->found ?? 'none', $engine->elsewhere, $engine->wanted, $engine->wanted,
        );
    }

    /**
     * Laravel compiles a view again only when its file is newer than the compiled copy. Composer keeps
     * the date a file has in the release, so a page opened before the update would stay the old one,
     * or fail on the new code.
     *
     * @return list<string>
     */
    private function clearViews(): array
    {
        return $this->artisanCommand(['view:clear']) === 0
            ? []
            : ['The compiled views could not be cleared, so the dashboard may show old pages: run php artisan view:clear.'];
    }

    /** @param  list<string>  $left */
    private function leftForYou(array $left): void
    {
        if ($left !== []) {
            $this->line('  Left for you:');
            foreach ($left as $line) {
                $this->line('    - '.$line);
            }
        }
    }

    /** In the new version: the engine, the configuration, astrolab.toml, doctor, the summary. */
    private function finish(string $before): int
    {
        $changed = [];
        $left = [];
        $failed = false;
        $installed = ltrim((string) $this->host->installedVersion(), 'v');
        if ($before !== $installed) {
            $changed[] = sprintf('package %s → %s', $before, $installed);
        }

        $settings = $this->laravel->make(Settings::class);
        $engine = $this->engine();
        $ready = $engine->found === $engine->wanted;
        if ($engine->needsDownload()) {
            try {
                $placed = $engine->replace($this->laravel->environmentFilePath());
                $ready = true;
                $changed[] = sprintf('engine %s → %s, SHA-256 checked', $engine->found ?? 'none', $engine->wanted);
                // The processes started below inherit this one's environment, old value and all.
                $inherited = getenv('ASTROLAB_BINARY_SHA256');
                if ($placed['recorded'] && ($inherited === false || $inherited === '' || strcasecmp($inherited, (string) $placed['old']) === 0)) {
                    putenv('ASTROLAB_BINARY_SHA256='.$placed['sha']);
                } else {
                    $left[] = 'Set this in the application\'s environment:  ASTROLAB_BINARY_SHA256='.$placed['sha'];
                }
                if (file_exists($settings->socket())) {
                    $left[] = 'Restart the engine daemon (astrolab:daemon): it still runs the old engine.';
                }
            } catch (RuntimeException $e) {
                $failed = true;
                $left[] = 'The engine was not updated: '.$e->getMessage().' The old one is still in place; run astrolab:update again.';
            }
        } elseif ($engine->elsewhere !== null && $engine->found !== $engine->wanted) {
            $left[] = $this->engineElsewhere($engine);
        }

        $file = $this->configFile();
        $config = ConfigUpdate::plan($file, $this->host->packageConfig(), $ready && $engine->elsewhere === null ? $engine->wanted : null);
        $left = [...$left, ...$config->left];
        $backup = null;
        $original = null;
        if ($config->code !== null) {
            $original = (string) Files::read($file);
            $backup = $this->backUp($file, $original, $before);
            if ($backup !== null && Files::replace($file, $config->code)) {
                $changed[] = 'config/astrolab.php: '.implode(', ', $config->added).' (the old file: '.basename($backup).')';
            } else {
                $failed = true;
                $backup = null;
                $left[] = 'config/astrolab.php could not be written; add by hand: '.implode(', ', $config->added).'.';
            }
        }

        $left = [...$left, ...$this->clearViews()];

        // The dashboard's provider, for an application that does not have it yet.
        if (is_file($file) && ! is_file($this->laravel->path('Providers/AstrolabServiceProvider.php'))) {
            $this->artisanCommand(['astrolab:install']);
        }

        if ($this->artisanCommand(['astrolab:install', '--engine-config']) !== 0) {
            $failed = true;
            if ($backup !== null && Files::replace($file, (string) $original)) {
                $changed = array_values(array_filter($changed, static fn (string $line): bool => ! str_starts_with($line, 'config/')));
                $left[] = 'The application did not load the new config/astrolab.php, so the old one was put back.';
                $this->artisanCommand(['astrolab:install', '--engine-config']);
            } else {
                $left[] = 'astrolab.toml was not written: run php artisan astrolab:install --engine-config.';
            }
        }

        if ($this->artisanCommand(['astrolab:doctor']) !== 0) {
            $failed = true;
            $left[] = 'Fix what astrolab:doctor reports above, then run it again.';
        }

        if ($this->option('recache') && $this->artisanCommand(['config:cache']) !== 0) {
            $left[] = 'The configuration is no longer cached: run php artisan config:cache.';
        }
        if ($this->laravel instanceof CachesRoutes && $this->laravel->routesAreCached() && $this->artisanCommand(['route:cache']) !== 0) {
            $left[] = 'Cached routes are from before the update: run php artisan route:cache.';
        }

        $this->summary($installed, $changed, $left, $failed);

        return $failed ? self::FAILURE : self::SUCCESS;
    }

    /**
     * @param  list<string>  $changed
     * @param  list<string>  $left
     */
    private function summary(string $version, array $changed, array $left, bool $failed): void
    {
        $this->line('');
        $this->line($failed ? '  Astrolab is at '.$version.', but not everything went well.' : '  Astrolab is at '.$version.'.');
        $this->line('  Changed:'.($changed === [] ? ' nothing' : ''));
        foreach ($changed as $line) {
            $this->line('    - '.$line);
        }
        $this->leftForYou($left);

        $package = require $this->host->packageConfig();
        $mine = is_file($this->configFile()) ? require $this->configFile() : [];
        $settings = new Settings(array_merge($package, (array) $mine), $this->laravel->basePath());
        if (! $settings->dashboardEnabled()) {
            $this->line('  The dashboard is off.');

            return;
        }
        $url = (string) $this->laravel['config']->get('app.url');
        $domain = (string) $settings->get('dashboard.domain', '');
        if ($domain !== '') {
            $url = (parse_url($url, PHP_URL_SCHEME) ?: 'https').'://'.$domain;
        }
        $this->line('  Dashboard: '.rtrim($url, '/').'/'.trim((string) $settings->get('dashboard.path', 'astrolab'), '/'));
    }

    private function engine(): Engine
    {
        $package = $this->host->packageConfig();
        $wanted = ConfigUpdate::pin($package) ?? (string) (require $package)['engine']['version'];
        // Read the file too: a cached configuration leaves .env unloaded.
        $environment = Env::get('ASTROLAB_ENGINE_VERSION');
        if ($environment === null && preg_match('/^ASTROLAB_ENGINE_VERSION=([^\r\n]+)/m', (string) Files::read($this->laravel->environmentFilePath()), $match) === 1) {
            $environment = trim($match[1], "\"' \t");
        }

        return new Engine(
            $this->host,
            $this->laravel->make(Settings::class),
            $this->laravel->basePath(),
            $wanted,
            ConfigUpdate::pin($this->configFile()),
            is_string($environment) ? $environment : null,
        );
    }

    /** Never writes over a backup that holds something else. */
    private function backUp(string $file, string $contents, string $version): ?string
    {
        for ($n = 1; $n < 100; $n++) {
            $backup = $file.'.bak-'.$version.($n === 1 ? '' : '.'.$n);
            if (Files::read($backup) === $contents) {
                return $backup;
            }
            if (! file_exists($backup)) {
                return Files::replace($backup, $contents) ? $backup : null;
            }
        }

        return null;
    }

    private function configFile(): string
    {
        return $this->laravel->configPath('astrolab.php');
    }

    /** @return list<string> */
    private function composer(): array
    {
        $phar = $this->laravel->basePath('composer.phar');

        return [...(is_file($phar) ? [PHP_BINARY, $phar] : ['composer']), '--working-dir='.$this->laravel->basePath(), '--no-interaction'];
    }

    /**
     * Another process of this application, so that it reads the files as they now are. What it
     * prints is shown.
     *
     * @param  list<string>  $arguments
     */
    private function artisanCommand(array $arguments): int
    {
        $environment = $this->hasOption('env') ? $this->option('env') : null;
        [$exit, $stdout, $errors] = $this->host->run([
            PHP_BINARY, $this->laravel->basePath('artisan'), ...$arguments,
            '--no-interaction',
            ...(is_string($environment) && $environment !== '' ? ['--env='.$environment] : []),
            ...($this->output->isDecorated() ? ['--ansi'] : []),
        ]);
        $this->raw($stdout);
        if ($exit !== 0) {
            $this->raw($errors);
        }

        return $exit;
    }

    private function raw(string $text): void
    {
        if ($text !== '') {
            $this->output->write(rtrim($text)."\n", false, OutputInterface::OUTPUT_RAW);
        }
    }
}
