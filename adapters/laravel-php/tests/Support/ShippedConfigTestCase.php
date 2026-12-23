<?php

declare(strict_types=1);

namespace Astrolab\Tests\Support;

use Astrolab\AstrolabServiceProvider;
use Orchestra\Testbench\TestCase as Orchestra;

/** The package booted with its shipped configuration, unlike {@see \Astrolab\Tests\TestCase}. */
abstract class ShippedConfigTestCase extends Orchestra
{
    protected function getPackageProviders($app): array
    {
        return [AstrolabServiceProvider::class];
    }
}
