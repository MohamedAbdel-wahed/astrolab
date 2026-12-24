<?php

declare(strict_types=1);

namespace Astrolab\Update;

use Astrolab\Client\ProcessRunner;
use Astrolab\Exceptions\AstrolabException;
use Composer\InstalledVersions;

/**
 * What `astrolab:update` needs from outside the application: programs to run, the installed
 * version and where releases are. Bound in the container, so a test can stand in for all of it.
 */
class Host
{
    public const PACKAGE = 'mohamedabdel-wahed/laravel-astrolab';

    private const RELEASES = 'https://github.com/MohamedAbdel-wahed/laravel-astrolab/releases/download';

    /**
     * @param  list<string>  $command  An ARGUMENT ARRAY. Never a string.
     * @return array{0: int, 1: string, 2: string}  Exit status, stdout, the end of stderr.
     */
    public function run(array $command, int $timeoutSeconds = 900): array
    {
        try {
            return ProcessRunner::run($command, '', $timeoutSeconds * 1000, 8_388_608);
        } catch (AstrolabException) {
            return [127, '', sprintf('%s could not be run, or did not finish in %d seconds.', basename($command[0]), $timeoutSeconds)];
        }
    }

    public function installedVersion(): ?string
    {
        return InstalledVersions::isInstalled(self::PACKAGE) ? InstalledVersions::getPrettyVersion(self::PACKAGE) : null;
    }

    public function releaseUrl(string $engineVersion): string
    {
        return self::RELEASES.'/v'.$engineVersion;
    }

    /** The config file of the package whose code is running. */
    public function packageConfig(): string
    {
        return dirname(__DIR__, 2).'/config/astrolab.php';
    }

    public function hasTerminal(): bool
    {
        return defined('STDIN') && stream_isatty(STDIN);
    }

    /** `uname -m` as the release files spell it, or null where there is no engine. */
    public function architecture(): ?string
    {
        if (PHP_OS_FAMILY !== 'Linux') {
            return null;
        }

        return match (php_uname('m')) {
            'x86_64', 'amd64' => 'x86_64',
            'aarch64', 'arm64' => 'aarch64',
            default => null,
        };
    }
}
