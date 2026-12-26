<?php

declare(strict_types=1);

namespace Astrolab\Commands;

use Astrolab\Update\Host;
use Symfony\Component\Console\Output\OutputInterface;

/** Composer, and artisan in a new process, for the commands that change the installation itself. */
trait RunsPrograms
{
    private Host $host;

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
