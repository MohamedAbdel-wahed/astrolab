<?php

declare(strict_types=1);

namespace Astrolab\Commands;

use Astrolab\Dashboard\Marks;
use Astrolab\Support\Access;
use Astrolab\Support\Settings;
use Astrolab\Update\Env;
use Astrolab\Update\Files;
use Astrolab\Update\Host;
use Astrolab\Update\Leftovers;
use Illuminate\Console\Command;
use Illuminate\Contracts\Foundation\CachesConfiguration;
use Illuminate\Contracts\Foundation\CachesRoutes;

/**
 * Takes Astrolab out of the application. The order matters: the application's own provider needs the
 * package, so with the package gone first every page would fail. Recorded data stays unless asked.
 */
final class UninstallCommand extends Command
{
    use RunsPrograms;

    protected $signature = 'astrolab:uninstall
        {--yes : Do not ask}
        {--data : Delete the recorded events and the done marks too; nothing brings them back}
        {--dry-run : Show what would be done and change nothing}';

    protected $description = 'Remove Astrolab from this application: its files, its settings and the package.';

    public function handle(Host $host, Settings $settings): int
    {
        $this->host = $host;
        $base = $this->laravel->basePath();
        $short = static fn (string $path): string => str_starts_with($path, $base.'/') ? substr($path, strlen($base) + 1) : $path;

        $manifest = json_decode((string) Files::read($base.'/composer.json'), true);
        $dev = isset($manifest['require-dev'][Host::PACKAGE]);
        if (! $dev && ! isset($manifest['require'][Host::PACKAGE])) {
            $this->components->error('composer.json does not name '.Host::PACKAGE.', so it cannot be removed from here. Nothing was changed.');

            return self::FAILURE;
        }

        // What would break without the package, first the application's own code.
        $provider = $this->laravel->path('Providers/AstrolabServiceProvider.php');
        $config = $this->laravel->configPath('astrolab.php');
        $lists = array_values(array_filter([$this->laravel->getBootstrapProvidersPath(), $this->laravel->configPath('app.php')], is_file(...)));
        $uses = Leftovers::uses($base, ['app', 'bootstrap', 'config', 'database', 'resources/views', 'routes'], [$provider, $config]);
        if ($uses !== []) {
            $this->components->error('Your own code uses Astrolab and would fail without it. Take these lines out first. Nothing was changed.');
            foreach (array_slice($uses, 0, 20) as $use) {
                $this->line('    '.$use);
            }
            if (count($uses) > 20) {
                $this->line('    and '.(count($uses) - 20).' more');
            }

            return self::FAILURE;
        }
        $changes = [];
        foreach ($lists as $file) {
            $code = (string) Files::read($file);
            $new = Leftovers::withoutProvider($code);
            if ($new === null) {
                $this->components->error('Take AstrolabServiceProvider out of '.$short($file).' by hand, then run this again. Nothing was changed.');

                return self::FAILURE;
            }
            if ($new !== $code) {
                $changes[$file] = [$code, $new];
            }
        }

        $left = new Leftovers($settings, $this->laravel->storagePath('astrolab'), $this->laravel->make(Marks::class)->file());
        $configs = array_values(array_filter([$config, ...(glob($config.'.bak-*') ?: [])], is_file(...)));
        $data = $left->data();
        $env = $this->laravel->environmentFilePath();
        $names = preg_match_all('/^(ASTROLAB_[A-Z0-9_]+)=/m', (string) Files::read($env), $match) > 0 ? array_values(array_unique($match[1])) : [];

        $this->line('');
        $this->line('  This will remove:');
        foreach ([...array_map($short, is_file($provider) ? [$provider] : []), ...array_map(static fn (string $file): string => 'its line in '.$short($file), array_keys($changes)), 'the package '.Host::PACKAGE, ...array_map($short, [...$configs, ...$left->engine()]), ...($names === [] ? [] : ['from .env: '.implode(', ', $names)])] as $step) {
            $this->line('    - '.$step);
        }
        if ($data !== []) {
            $this->line($this->option('data') ? '  And your recorded data, for good:' : '  Your recorded data stays:');
            foreach ($data as $path) {
                $this->line('    - '.$short($path));
            }
        }
        $this->line('  Your logs are not touched.');
        $this->line('');

        if ($this->option('dry-run')) {
            $this->components->info('Dry run: nothing was changed.');

            return self::SUCCESS;
        }
        $delete = (bool) $this->option('data');
        if (! $this->option('yes')) {
            if (! $this->input->isInteractive() || ! $this->host->hasTerminal()) {
                $this->components->warn('There is no terminal to ask on. Run it again with --yes. Nothing was changed.');

                return self::FAILURE;
            }
            if (! $this->confirm('Remove Astrolab now?', false)) {
                $this->line('  Nothing was changed.');

                return self::FAILURE;
            }
            if ($data !== [] && ! $delete) {
                $delete = $this->confirm('Delete the recorded events and done marks too? Nothing brings them back.', false);
            }
        }

        // The hash key is what makes kept events comparable with later ones.
        if (! $delete) {
            $names = array_values(array_diff($names, ['ASTROLAB_HASH_KEY']));
        }
        $access = $this->access((string) $settings->get('dashboard.nginx_log', ''));

        $recache = $this->laravel instanceof CachesConfiguration && $this->laravel->configurationIsCached();
        $reroute = $this->laravel instanceof CachesRoutes && $this->laravel->routesAreCached();
        // From here on the package's files may be gone: nothing of it is loaded for the first time below.
        array_map(class_exists(...), [Env::class, Access::class]);
        if (! $this->removePackage($provider, $changes, $dev, $recache, $reroute)) {
            return self::FAILURE;
        }

        $failed = [];
        foreach ($configs as $file) {
            Leftovers::remove($file) || $failed[] = $short($file);
        }
        $engine = $left->engine();
        $left->removeEngine() || $failed = [...$failed, ...array_map($short, array_filter($engine, file_exists(...)) ?: [$this->laravel->storagePath('astrolab')])];
        $text = Files::read($env);
        if ($text !== null && $names !== [] && ! Files::replace($env, Env::with($text, array_fill_keys($names, null)))) {
            $failed[] = 'in .env: '.implode(', ', $names);
        }
        if ($delete) {
            foreach ($data as $path) {
                if (! $left->isOurs($path)) {
                    $failed[] = $short($path).': you chose this folder, so look what else is in it before you delete it';
                } elseif (! Leftovers::remove($path)) {
                    $failed[] = $short($path).' belongs to the user the website runs as: sudo rm -r '.Access::word($short($path));
                }
            }
            $left->removeEngine();
        }
        $this->artisanCommand(['view:clear']);
        if ($recache && $this->artisanCommand(['config:cache']) !== 0) {
            $failed[] = 'The configuration is no longer cached: run php artisan config:cache.';
        }
        if ($reroute && $this->artisanCommand(['route:cache']) !== 0) {
            $failed[] = 'The routes are no longer cached: run php artisan route:cache.';
        }

        $this->components->info('Astrolab is removed.');
        if ($failed !== []) {
            $this->line('  Left for you:');
            foreach ($failed as $line) {
                $this->line('    - '.$line);
            }
        }
        if ($access !== []) {
            $this->line('  The website may still read nginx\'s log. To take that back:');
            foreach ($access as $line) {
                $this->line('    '.$line);
            }
        }

        return self::SUCCESS;
    }

    /**
     * The provider, its line and the package, or none of them.
     *
     * @param  array<string, array{0: string, 1: string}>  $changes
     */
    private function removePackage(string $provider, array $changes, bool $dev, bool $recache, bool $reroute): bool
    {
        $before = array_map(static fn (array $change): string => $change[0], $changes);
        foreach ([$provider, $this->laravel->basePath('composer.json'), $this->laravel->basePath('composer.lock')] as $file) {
            if (($text = Files::read($file)) !== null) {
                $before[$file] = $text;
            }
        }

        // Cached settings would go on naming the provider.
        $why = $recache && $this->artisanCommand(['config:clear']) !== 0 || $reroute && $this->artisanCommand(['route:clear']) !== 0 ? 'The caches could not be cleared.' : null;
        foreach ($why === null ? $changes : [] as $file => [, $new]) {
            $why ??= Files::replace($file, $new) ? null : $file.' could not be written.';
        }
        if ($why === null && is_file($provider) && ! Leftovers::remove($provider)) {
            $why = $provider.' could not be deleted.';
        }
        $ran = false;
        if ($why === null) {
            $this->line('  Running composer; this can take a minute.');
            $ran = true;
            [$exit, , $errors] = $this->host->run([...$this->composer(), 'remove', Host::PACKAGE, ...($dev ? ['--dev'] : [])]);
            if ($exit === 0) {
                return true;
            }
            $why = 'Composer did not remove the package. This is what it said:'."\n".rtrim($errors);
        }

        foreach ($before as $file => $text) {
            if (Files::read($file) !== $text) {
                Files::replace($file, $text);
            }
        }
        $whole = ! $ran || $this->host->run([...$this->composer(), 'install'])[0] === 0;
        foreach ([...($recache ? ['config:cache'] : []), ...($reroute ? ['route:cache'] : [])] as $command) {
            $this->artisanCommand([$command]);
        }
        $this->components->error('Astrolab was not removed.');
        $this->raw($why);
        $this->line($whole ? '  Everything is as it was.' : '  The files are back; run composer install to restore vendor/.');

        return false;
    }

    /**
     * How to take back what astrolab:nginx --user allowed.
     *
     * @return list<string>
     */
    private function access(string $log): array
    {
        if ($log === '' || ! is_dir(dirname($log))) {
            return [];
        }
        $commands = [];
        foreach ([[$log, 'sudo setfacl -x u:%s %s', '/^user:([^:]+):r--/m'], [dirname($log), 'sudo setfacl -d -x u:%s %s', '/^default:user:([^:]+):r--/m']] as [$path, $command, $pattern]) {
            [$exit, $stdout] = $this->host->run(['getfacl', '-p', '-c', $path], 10);
            if ($exit === 0 && preg_match_all($pattern, $stdout, $match) > 0) {
                foreach ($match[1] as $user) {
                    $commands[] = sprintf($command, $user, $path);
                }
            }
        }

        return $commands;
    }
}
