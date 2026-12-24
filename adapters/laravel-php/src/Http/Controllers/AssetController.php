<?php

declare(strict_types=1);

namespace Astrolab\Http\Controllers;

use Symfony\Component\HttpFoundation\BinaryFileResponse;

/** The stylesheet and the script, served from the package: nothing to publish or build. */
final class AssetController
{
    private const DIRECTORY = __DIR__.'/../../../resources/dist/';

    /** By their name in the address. */
    private const FILES = [
        'style' => ['astrolab.css', 'text/css'],
        'script' => ['astrolab.js', 'text/javascript'],
    ];

    public function __invoke(string $file): BinaryFileResponse
    {
        // The route allows these two names only.
        [$name, $type] = self::FILES[$file] ?? abort(404);

        return new BinaryFileResponse(self::DIRECTORY.$name, 200, [
            'Content-Type' => $type.'; charset=utf-8',
            'Cache-Control' => 'private, max-age=31536000, immutable',
            'X-Content-Type-Options' => 'nosniff',
        ]);
    }

    /** The address changes with the file, so a browser never keeps an old one. */
    public static function url(string $file): string
    {
        return route('astrolab.asset', ['file' => $file, 'v' => substr((string) hash_file('xxh128', self::DIRECTORY.self::FILES[$file][0]), 0, 12)], false);
    }
}
