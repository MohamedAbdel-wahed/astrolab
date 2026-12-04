<?php

declare(strict_types=1);

namespace Astrolab\Commands;

use Astrolab\Support\Quiet;
use Astrolab\Support\Settings;
use Illuminate\Console\Command;

final class InstallCommand extends Command
{
    protected $signature = 'astrolab:install {--force : Overwrite an existing config/astrolab.php} {--no-publish : Skip publishing config/astrolab.php}';

    protected $description = 'Publish config/astrolab.php, create storage/astrolab/, and verify the engine binary.';

    public function handle(Settings $settings): int
    {
        if (! $this->option('no-publish')) {
            $this->call('vendor:publish', ['--tag' => 'astrolab-config'] + ($this->option('force') ? ['--force' => true] : []));
        }

        $failed = false;

        // Storage: created with an explicit mode AND chmod, never by changing the process umask
        // (umask is process-global; decision A14).
        $root = $settings->path((string) $settings->get('storage.root', 'storage/astrolab'));
        $mode = $this->mode((string) $settings->get('storage.dir_mode', '0750'));
        foreach ([$root, $settings->path((string) $settings->get('storage.export_dir', $root.'/exports')), dirname($settings->binary())] as $dir) {
            if (! is_dir($dir) && ! Quiet::call(static fn () => mkdir($dir, $mode, true)) && ! is_dir($dir)) {
                $this->components->error('Could not create a storage directory.');
                $failed = true;

                continue;
            }
            Quiet::call(static fn () => chmod($dir, $mode));
        }

        if ($this->isUnderPublic($root)) {
            $this->components->error('storage.root resolves under the public directory. Move it: it holds raw event data.');
            $failed = true;
        } else {
            $this->components->info('Storage directories ready.');
        }

        $failed = ! $this->verifyBinary($settings) || $failed;

        return $failed ? self::FAILURE : self::SUCCESS;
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

    private function mode(string $octal): int
    {
        return preg_match('/^0?[0-7]{3}$/D', $octal) === 1 ? (int) octdec($octal) : 0750;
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
