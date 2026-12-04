<?php

declare(strict_types=1);

use Astrolab\Column;
use Astrolab\Exceptions\ResultDecodeError;
use Astrolab\Result;
use Astrolab\Support\Json;

function resultJson(string $rows, string $columns): string
{
    return '{"rows":'.$rows.',"meta":{"spec_version":"1.0","columns":'.$columns.',"rows_scanned":3,"skipped_lines":0,"duration_ms":5,"cache_hit":false}}';
}

const MONEY_COLUMNS = '[{"name":"city","type":"string"},{"name":"amount_sum","type":"money","currency":"EGP","scale":2}]';

it('round-trips money beyond 2^53 exactly', function () {
    // 2^53 + 1 cannot be represented as a float: 9007199254740993 would come back ...992.
    $json = resultJson('[{"city":"Cairo","amount_sum":"9007199254740993"}]', MONEY_COLUMNS);

    $result = Result::fromArray(Json::decode($json));
    $money = $result->rows[0]['amount_sum'];

    expect($money)->toBeInt()
        ->and($money)->toBe(9_007_199_254_740_993)
        ->and($money)->not->toBe((int) (float) 9_007_199_254_740_993)
        // the raw wire string is kept for BCMath callers
        ->and($result->rawRows[0]['amount_sum'])->toBe('9007199254740993');
});

it('round-trips the extremes of i64', function (string $wire) {
    $result = Result::fromArray(Json::decode(resultJson('[{"city":"x","amount_sum":"'.$wire.'"}]', MONEY_COLUMNS)));

    expect((string) $result->rows[0]['amount_sum'])->toBe($wire);
})->with(['9223372036854775807', '-9223372036854775808', '0', '-1']);

it('does not let json_decode turn a big bare number into a float', function () {
    // If an engine ever sent money as a bare number, the decoder keeps it an exact STRING...
    $decoded = Json::decode('{"v":9007199254740993}');
    expect($decoded['v'])->toBe(9_007_199_254_740_993);

    // ...and beyond the platform int it must be a string, never a lossy float.
    $decoded = Json::decode('{"v":92233720368547758070}');
    expect($decoded['v'])->toBeString()->toBe('92233720368547758070');
});

it('refuses a money column that is not a JSON string of integer minor units', function (string $rows) {
    expect(fn () => Result::fromArray(Json::decode(resultJson($rows, MONEY_COLUMNS))))
        ->toThrow(ResultDecodeError::class);
})->with([
    'bare number' => ['[{"city":"x","amount_sum":450}]'],
    'float string' => ['[{"city":"x","amount_sum":"450.75"}]'],
    'exponent' => ['[{"city":"x","amount_sum":"1e3"}]'],
    'leading zero' => ['[{"city":"x","amount_sum":"0450"}]'],
    'beyond i64' => ['[{"city":"x","amount_sum":"9223372036854775808"}]'],
]);

it('keeps a null money value null (an empty sum is null, decision D2)', function () {
    $result = Result::fromArray(Json::decode(resultJson('[{"city":"x","amount_sum":null}]', MONEY_COLUMNS)));

    expect($result->rows[0]['amount_sum'])->toBeNull();
});

it('decodes by DECLARED type, never by the shape of the value', function () {
    // The same string value: money in one column, plain string in the other.
    $columns = '[{"name":"label","type":"string"},{"name":"amount_sum","type":"money","currency":"EGP","scale":2}]';
    $result = Result::fromArray(Json::decode(resultJson('[{"label":"12345","amount_sum":"12345"}]', $columns)));

    expect($result->rows[0]['label'])->toBeString()->toBe('12345')
        ->and($result->rows[0]['amount_sum'])->toBeInt()->toBe(12345);
});

it('errors on an unknown column type instead of falling back to string', function () {
    $columns = '[{"name":"x","type":"decimal"}]';

    expect(fn () => Result::fromArray(Json::decode(resultJson('[{"x":"1"}]', $columns))))
        ->toThrow(ResultDecodeError::class, 'Unknown column type');
});

it('errors when a row has a column meta.columns does not declare', function () {
    expect(fn () => Result::fromArray(Json::decode(resultJson('[{"city":"x","surprise":1}]', MONEY_COLUMNS))))
        ->toThrow(ResultDecodeError::class);
});

it('formats minor units with the declared scale, without floats', function () {
    $column = new Column('amount_sum', 'money', 'EGP', 2);

    expect($column->formatMinor(45075))->toBe('450.75')
        ->and($column->formatMinor('5'))->toBe('0.05')
        ->and($column->formatMinor('-5'))->toBe('-0.05')
        ->and($column->formatMinor('9007199254740993'))->toBe('90071992547409.93')
        ->and((new Column('y', 'money', 'JPY', 0))->formatMinor(450))->toBe('450');
});
