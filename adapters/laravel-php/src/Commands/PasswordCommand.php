<?php

declare(strict_types=1);

namespace Astrolab\Commands;

use Astrolab\Dashboard\Password;
use Astrolab\Support\Settings;
use Astrolab\Update\Files;
use Illuminate\Console\Command;
use Illuminate\Contracts\Foundation\CachesConfiguration;

/** Asks for the dashboard's password and keeps its hash in .env. */
final class PasswordCommand extends Command
{
    protected $signature = 'astrolab:password {--remove : Take the password away}';

    protected $description = 'Choose the password that opens the dashboard.';

    public function handle(Settings $settings): int
    {
        $config = $settings->get('dashboard');
        if (! is_array($config) || ! array_key_exists('password', $config)) {
            $this->components->error('config/astrolab.php is from an older version. Run php artisan astrolab:update first.');

            return self::FAILURE;
        }

        $line = '';
        if (! $this->option('remove')) {
            $password = (string) $this->secret(sprintf('Password for the dashboard, at least %d characters (it is not shown as you type)', Password::MIN_LENGTH));
            if (mb_strlen($password) < Password::MIN_LENGTH || strlen($password) > 72) {
                $this->components->error(sprintf('It needs %d to 72 characters. Nothing was changed.', Password::MIN_LENGTH));

                return self::FAILURE;
            }
            if ((string) $this->secret('The same again') !== $password) {
                $this->components->error('The two are not the same. Nothing was changed.');

                return self::FAILURE;
            }
            // Single quotes: a hash is full of $, which .env would read as names.
            $line = "ASTROLAB_PASSWORD='".password_hash($password, PASSWORD_BCRYPT)."'";
        }

        $file = $this->laravel->environmentFilePath();
        $text = Files::read($file);
        if ($text === null) {
            $this->components->error('There is no .env here to keep it in. Nothing was changed.');
            if ($line !== '') {
                $this->line('  Set this in the application\'s environment:  '.$line);
            }

            return self::FAILURE;
        }
        $text = (string) preg_replace('/^ASTROLAB_PASSWORD=.*(\R|\z)/m', '', $text);
        if ($line !== '') {
            $text .= ($text === '' || str_ends_with($text, "\n") ? '' : "\n").$line."\n";
        }
        if (! Files::replace($file, $text)) {
            $this->components->error('.env could not be written. Nothing was changed.');

            return self::FAILURE;
        }

        if ($this->laravel instanceof CachesConfiguration && $this->laravel->configurationIsCached()) {
            $this->components->warn('The configuration is cached: run php artisan config:cache.');
        }
        $this->components->info($line === '' ? 'The password is gone.' : 'Done. Open /'.trim((string) $settings->get('dashboard.path', 'astrolab'), '/').' and sign in with it.');

        return self::SUCCESS;
    }
}
