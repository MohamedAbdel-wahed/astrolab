<?php

declare(strict_types=1);

namespace Astrolab\Commands;

use Astrolab\Support\Access;
use Astrolab\Support\Nginx;
use Astrolab\Support\Settings;
use Astrolab\Support\Sudo;
use Astrolab\Update\Env;
use Astrolab\Update\Files;
use Illuminate\Console\Command;
use Illuminate\Contracts\Foundation\CachesConfiguration;

/** Puts nginx's error log among the logs of the dashboard: finds it, asks, and keeps its place in .env. */
final class NginxCommand extends Command
{
    protected $signature = 'astrolab:nginx {file? : The error log, when it is not the one found} {--user= : Let this user read it too: the one the website runs as} {--remove : Take it away again} {--if-found : Say nothing when there is no nginx here}';

    protected $description = "Show nginx's error log on the log pages: why a request failed before it reached Laravel.";

    public function handle(Settings $settings, Nginx $nginx, Sudo $sudo): int
    {
        $config = $settings->get('dashboard');
        if (! is_array($config) || ! array_key_exists('nginx_log', $config)) {
            $this->components->error('config/astrolab.php is from an older version. Run php artisan astrolab:update first.');

            return self::FAILURE;
        }
        if ($this->option('remove')) {
            return $this->keep(null, $settings);
        }

        $user = $this->option('user');
        if ($user !== null && (! is_string($user) || preg_match('/^[a-z_][a-z0-9_.-]*$/iD', $user) !== 1 || (function_exists('posix_getpwnam') && posix_getpwnam($user) === false))) {
            $this->components->error('There is no such user on this server. Nothing was changed.');

            return self::FAILURE;
        }

        // Letting a user read it is about the log that is shown already, if there is one.
        $file = $this->argument('file') ?? ($user === null ? null : $config['nginx_log']);
        $own = true;
        if ($file === null) {
            $found = $nginx->errorLog(public_path());
            if ($found === null) {
                if ($this->option('if-found')) {
                    return self::SUCCESS;
                }
                $this->components->error('No error log of nginx was found on this server. Name it: php artisan astrolab:nginx /path/to/error.log');

                return self::FAILURE;
            }
            ['file' => $file, 'own' => $own] = $found;
        }
        if (! is_string($file) || ! Nginx::isFile($file)) {
            $this->components->error('That is not the full path of a file. Nothing was changed.');

            return self::FAILURE;
        }

        if ($user !== null && $this->shown($settings, $file)) {
            return $this->allow($file, $user, $sudo);
        }

        $this->newLine();
        $this->line('  '.($this->argument('file') === null ? 'Found: ' : 'Log: ').$file);
        if (! $own) {
            $this->line('  Other sites may write to it too, so you would see their errors as well.');
        }
        if (! $this->confirm('Show its errors on the Logs page?', true)) {
            $this->line('  Nothing was changed. Later: php artisan astrolab:nginx');

            return self::SUCCESS;
        }

        $kept = $this->keep($file, $settings, $user === null);

        return $kept === self::SUCCESS && $user !== null ? $this->allow($file, $user, $sudo) : $kept;
    }

    /** Whether the log pages have this file already, from .env or written out among the sources. */
    private function shown(Settings $settings, string $file): bool
    {
        foreach ((array) $settings->get('sources', []) as $source) {
            if (is_array($source) && ($source['parser'] ?? null) === 'nginx_error' && rtrim((string) ($source['base_dir'] ?? ''), '/').'/'.rtrim((string) ($source['glob'] ?? ''), '*') === $file) {
                return true;
            }
        }

        return false;
    }

    /** Says what it will run, asks, and runs only that. */
    private function allow(string $file, string $user, Sudo $sudo): int
    {
        if (! $sudo->has('setfacl')) {
            $this->components->error('The tool setfacl is missing. Install it with sudo apt install acl, then run this again.');

            return self::FAILURE;
        }
        $commands = Access::grant($file, $user);
        $this->newLine();
        $this->line("  To let the website ($user) read this log, and new logs made in ".dirname($file).', this runs:');
        foreach ($commands as $command) {
            $this->line('    sudo '.implode(' ', $command));
        }
        // Without someone to answer, nothing is run as root.
        if (! $this->input->isInteractive() || ! $this->confirm('Run it now?', true)) {
            $this->line('  No permission was changed.');

            return self::SUCCESS;
        }
        foreach ($commands as $command) {
            if (! $sudo->run($command)) {
                $this->components->error('That did not work: sudo '.implode(' ', $command));

                return self::FAILURE;
            }
        }
        $this->components->info('Done. Reload the page.');

        return self::SUCCESS;
    }

    private function keep(?string $file, Settings $settings, bool $last = true): int
    {
        $zone = Nginx::timezone();
        $path = $this->laravel->environmentFilePath();
        $text = Files::read($path);
        $text = $text === null ? null : Env::with($text, ['ASTROLAB_NGINX_LOG' => $file, 'ASTROLAB_NGINX_TIMEZONE' => $file === null ? null : $zone]);
        if ($text === null || ! Files::replace($path, $text)) {
            $this->components->error('.env could not be written. Nothing was changed.');

            return self::FAILURE;
        }

        // The engine has settings of its own, made from these; this process still has the old ones.
        config(['astrolab.dashboard.nginx_log' => $file, 'astrolab.dashboard.nginx_timezone' => $file === null ? null : $zone]);
        $this->laravel->forgetInstance(Settings::class);
        if ($this->callSilently('astrolab:install', ['--engine-config' => true]) !== self::SUCCESS) {
            $this->components->error('.env was changed, but not the engine\'s settings. Run php artisan astrolab:install --engine-config to see why.');

            return self::FAILURE;
        }
        if ($this->laravel instanceof CachesConfiguration && $this->laravel->configurationIsCached()) {
            $this->components->warn('The configuration is cached: run php artisan config:cache.');
        }

        if (! $last) {
            return self::SUCCESS;
        }
        // Whether the website may read it, only the website can tell: it is often another user than this one.
        $this->components->info($file === null ? 'nginx\'s errors are no longer shown.'
            : 'Done. Open /'.trim((string) $settings->get('dashboard.path', 'astrolab'), '/').'/logs/nginx_error. If the website may not read the file, that page says how to allow it.');

        return self::SUCCESS;
    }
}
