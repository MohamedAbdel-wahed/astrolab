<?php

declare(strict_types=1);

namespace Astrolab\Tests\Support;

use Opis\JsonSchema\Validator;

/**
 * Helpers around the repository's contract files in `spec/v1/`.
 */
final class Specs
{
    public const SCHEMA_ID = 'https://github.com/MohamedAbdel-wahed/laravel-astrolab/spec/v1/astrolab-spec-1.0.json';

    public static function root(): string
    {
        return dirname(__DIR__, 4).'/spec/v1';
    }

    /** @return array<string, mixed> */
    public static function example(string $name, bool $invalid = false): array
    {
        $path = self::root().'/examples/'.($invalid ? 'invalid/' : '').$name.'.json';
        if (! is_file($path)) {
            throw new \RuntimeException('Missing contract file: '.$path);
        }

        return json_decode((string) file_get_contents($path), true, 512, JSON_THROW_ON_ERROR);
    }

    /** @return list<string> */
    public static function exampleNames(bool $invalid = false): array
    {
        $files = glob(self::root().'/examples/'.($invalid ? 'invalid/' : '').'*.json') ?: [];

        return array_map(static fn (string $f): string => basename($f, '.json'), $files);
    }

    /**
     * Validate a spec array against the closed JSON Schema (draft 2020-12).
     *
     * @param  array<mixed>  $spec
     * @return list<string> Error messages; empty means valid.
     */
    public static function violations(array $spec): array
    {
        static $validator = null;
        if ($validator === null) {
            $validator = new Validator;
            $validator->resolver()->registerFile(self::SCHEMA_ID, self::root().'/astrolab-spec-1.0.json');
        }

        $data = json_decode(json_encode($spec, JSON_THROW_ON_ERROR));
        $result = $validator->validate($data, self::SCHEMA_ID);

        if ($result->isValid()) {
            return [];
        }

        $error = $result->error();

        return [$error === null ? 'invalid' : $error->message()];
    }

    /**
     * Sort object keys recursively; lists keep their order. Two specs are "equivalent" when their
     * normalised forms are identical.
     *
     * @return mixed
     */
    public static function normalise(mixed $value): mixed
    {
        if (! is_array($value)) {
            return $value;
        }
        $value = array_map(self::normalise(...), $value);
        if (! array_is_list($value)) {
            ksort($value);
        }

        return $value;
    }
}
