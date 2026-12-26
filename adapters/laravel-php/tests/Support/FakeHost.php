<?php

declare(strict_types=1);

namespace Astrolab\Tests\Support;

use Astrolab\Commands\UpdateCommand;
use Astrolab\Support\Settings;
use Astrolab\Update\Host;
use Illuminate\Support\Facades\Artisan;
use Symfony\Component\Console\Input\ArrayInput;
use Symfony\Component\Console\Output\BufferedOutput;

/**
 * Stands in for composer, curl and new artisan processes. Nothing leaves the machine: a download
 * is a copy out of `$release`, and an artisan command runs here after reading the config again.
 */
final class FakeHost extends Host
{
    public const URL = 'https://releases.invalid';

    /** @var list<list<string>> */
    public array $commands = [];

    public string $installed = '0.2.0';

    public string $latest = '0.2.0';

    public ?string $showError = null;

    public ?string $requireError = null;

    /** Composer changes the files and then fails, as a failing script does. */
    public bool $requireDirties = false;

    public bool $terminal = false;

    public int $doctorStatus = 0;

    public ?string $loadError = null;

    /** @var array<string, string> what getfacl prints, by path */
    public array $access = [];

    /** What `$look` saw when composer removed the package. */
    public mixed $atRemoval = null;

    public ?\Closure $look = null;

    public function __construct(public string $release, public string $package) {}

    public function installedVersion(): ?string
    {
        return $this->installed;
    }

    public function releaseUrl(string $engineVersion): string
    {
        return self::URL.'/v'.$engineVersion;
    }

    public function packageConfig(): string
    {
        return $this->package;
    }

    public function hasTerminal(): bool
    {
        return $this->terminal;
    }

    public function architecture(): ?string
    {
        return 'x86_64';
    }

    public function run(array $command, int $timeoutSeconds = 900): array
    {
        $this->commands[] = $command;

        if (in_array('show', $command, true)) {
            return $this->showError === null
                ? [0, json_encode(['name' => self::PACKAGE, 'versions' => [$this->installed], 'latest' => $this->latest]), '']
                : [1, '', $this->showError];
        }
        if (in_array('require', $command, true)) {
            if ($this->requireError !== null) {
                if ($this->requireDirties) {
                    file_put_contents(base_path('composer.lock'), 'half done');
                }

                return [2, '', $this->requireError];
            }
            $this->installed = $this->latest;

            return [0, '', ''];
        }
        if ($command[0] === 'getfacl') {
            return [0, $this->access[end($command)] ?? '', ''];
        }
        if (in_array('remove', $command, true)) {
            if ($this->requireError !== null) {
                file_put_contents(base_path('composer.lock'), 'half done');

                return [2, '', $this->requireError];
            }
            $this->atRemoval = ($this->look)();

            return [0, '', ''];
        }
        if (in_array('install', $command, true)) {
            return [0, '', ''];
        }
        if ($command[0] === 'curl') {
            [$out, $url] = [$command[5], $command[6]];
            $file = $this->release.substr($url, strlen(self::URL));

            return is_file($file) && copy($file, $out) ? [0, '', ''] : [22, '', 'curl: (22) 404'];
        }

        return $this->artisan(array_slice($command, 2));
    }

    /** @return list<string> the artisan commands that were started, without their options */
    public function artisans(): array
    {
        return array_values(array_map(
            static fn (array $c): string => $c[2],
            array_filter($this->commands, static fn (array $c): bool => ($c[1] ?? '') === base_path('artisan')),
        ));
    }

    /** What a new process would have read. */
    public function reload(): void
    {
        $file = config_path('astrolab.php');
        config(['astrolab' => array_merge(require $this->package, is_file($file) ? require $file : [])]);
        app()->forgetInstance(Settings::class);
    }

    /**
     * @param  list<string>  $arguments
     * @return array{0: int, 1: string, 2: string}
     */
    private function artisan(array $arguments): array
    {
        $name = array_shift($arguments);
        if ($name === 'astrolab:doctor') {
            return [$this->doctorStatus, "doctor ran\n", ''];
        }
        if (in_array($name, ['config:clear', 'config:cache', 'route:clear', 'route:cache', 'view:clear'], true)) {
            return [0, '', ''];
        }
        if ($name === 'astrolab:install' && $this->loadError !== null) {
            $error = $this->loadError;
            $this->loadError = null;

            return [1, '', $error];
        }

        $options = [];
        foreach ($arguments as $argument) {
            [$key, $value] = explode('=', $argument, 2) + [1 => true];
            if (! in_array($key, ['--ansi', '--no-interaction'], true)) {
                $options[$key] = $value;
            }
        }
        $this->reload();
        $buffer = new BufferedOutput;
        if ($name === 'astrolab:update') {
            // Not through Artisan: that would reuse the command object which is running now.
            $command = new UpdateCommand;
            $command->setLaravel(app());

            return [$command->run(new ArrayInput($options), $buffer), $buffer->fetch(), ''];
        }

        return [Artisan::call($name, $options, $buffer), $buffer->fetch(), ''];
    }
}
