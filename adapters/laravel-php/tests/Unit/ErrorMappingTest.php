<?php

declare(strict_types=1);

use Astrolab\Client\Protocol;
use Astrolab\Exceptions\AnalysisUnsupported;
use Astrolab\Exceptions\ArithmeticOverflow;
use Astrolab\Exceptions\CompactionLocked;
use Astrolab\Exceptions\EngineError;
use Astrolab\Exceptions\EngineUnavailable;
use Astrolab\Exceptions\FieldNotAllowed;
use Astrolab\Exceptions\FirstSeenUnavailable;
use Astrolab\Exceptions\InvalidMoney;
use Astrolab\Exceptions\InvalidSpec;
use Astrolab\Exceptions\IoError;
use Astrolab\Exceptions\LimitExceeded;
use Astrolab\Exceptions\ManifestCorrupt;
use Astrolab\Exceptions\NumericFieldRequired;
use Astrolab\Exceptions\PathRefused;
use Astrolab\Exceptions\ProtocolVersionUnsupported;
use Astrolab\Exceptions\QueryTimeout;
use Astrolab\Exceptions\ResultTooLarge;
use Astrolab\Exceptions\SecurityNotConfigured;
use Astrolab\Exceptions\TooBusy;
use Astrolab\Exceptions\UnknownSource;
use Astrolab\Support\ErrorMapper;

it('maps every core error code to its exception class', function (string $code, string $class) {
    $exception = ErrorMapper::fromCode($code, 'some message', ['k' => 'v']);

    expect($exception)->toBeInstanceOf($class)
        ->and($exception::class)->toBe($class)
        ->and($exception->errorCode())->toBe($code)
        ->and($exception->details())->toBe(['k' => 'v']);
})->with([
    // docs/api-surface.md "Error mapping"
    ['spec_invalid', InvalidSpec::class],
    ['limit_exceeded', LimitExceeded::class],
    ['timeout', QueryTimeout::class],
    ['source_unknown', UnknownSource::class],
    ['path_refused', PathRefused::class],
    ['money_must_be_minor_units', InvalidMoney::class],
    ['arithmetic_overflow', ArithmeticOverflow::class],
    ['field_not_allowed', FieldNotAllowed::class],
    ['engine_unavailable', EngineUnavailable::class],
    // codes core/src/error.rs emits that the table does not list
    ['security_not_configured', SecurityNotConfigured::class],
    ['too_busy', TooBusy::class],
    ['result_too_large', ResultTooLarge::class],
    ['protocol_version_unsupported', ProtocolVersionUnsupported::class],
    ['analysis_unsupported', AnalysisUnsupported::class],
    ['numeric_field_required', NumericFieldRequired::class],
    ['first_seen_unavailable', FirstSeenUnavailable::class],
    ['io_error', IoError::class],
    ['compaction_locked', CompactionLocked::class],
    ['manifest_corrupt', ManifestCorrupt::class],
]);

it('keys on the CODE and never reads the message', function () {
    // A message that LOOKS like another code must not influence the mapping.
    $misleading = ErrorMapper::fromCode('timeout', 'limit_exceeded: path_refused: spec_invalid');
    expect($misleading)->toBeInstanceOf(QueryTimeout::class);

    // Identical messages, different codes, different classes.
    expect(ErrorMapper::fromCode('limit_exceeded', 'same text'))->toBeInstanceOf(LimitExceeded::class)
        ->and(ErrorMapper::fromCode('spec_invalid', 'same text'))->toBeInstanceOf(InvalidSpec::class);

    // An unknown code is reported faithfully as EngineError even when the message names a known one.
    $unknown = ErrorMapper::fromCode('brand_new_code', 'limit_exceeded');
    expect($unknown)->toBeInstanceOf(EngineError::class)
        ->and($unknown->errorCode())->toBe('brand_new_code');
});

it('exposes structured details from the error object', function () {
    $limit = ErrorMapper::fromErrorObject(['code' => 'limit_exceeded', 'message' => 'm', 'details' => ['limit' => 'max_group_cardinality', 'value' => 100000]]);
    expect($limit)->toBeInstanceOf(LimitExceeded::class)
        ->and($limit->limit())->toBe('max_group_cardinality')
        ->and($limit->value())->toBe(100000);

    $refused = ErrorMapper::fromErrorObject(['code' => 'path_refused', 'message' => 'm', 'details' => ['source' => 'nginx', 'reason' => 'symlink']]);
    expect($refused)->toBeInstanceOf(PathRefused::class)
        ->and($refused->source())->toBe('nginx')
        ->and($refused->reason())->toBe('symlink')
        ->and($refused->details())->toBe(['source' => 'nginx', 'reason' => 'symlink']);

    $money = ErrorMapper::fromErrorObject(['code' => 'money_must_be_minor_units', 'message' => 'm', 'details' => ['field' => 'amount']]);
    expect($money)->toBeInstanceOf(InvalidMoney::class)->and($money->field())->toBe('amount');

    $manifest = ErrorMapper::fromErrorObject(['code' => 'manifest_corrupt', 'message' => 'm', 'details' => ['reason' => 'too_large']]);
    expect($manifest)->toBeInstanceOf(ManifestCorrupt::class)->and($manifest->reason())->toBe('too_large');
});

it('maps through the protocol envelope', function () {
    $envelope = ['ok' => false, 'id' => 'abc', 'error' => ['code' => 'arithmetic_overflow', 'message' => 'overflow in amount', 'details' => ['field' => 'amount']]];

    expect(fn () => Protocol::parseEnvelope($envelope, 'abc'))->toThrow(ArithmeticOverflow::class);
});

it('rejects a response whose id does not match the request', function () {
    expect(fn () => Protocol::parseEnvelope(['ok' => true, 'id' => 'other', 'result' => []], 'abc'))
        ->toThrow(\Astrolab\Exceptions\ProtocolError::class);
});

it('keeps every mapped exception under one base class', function () {
    foreach (ErrorMapper::MAP as $class) {
        expect(is_subclass_of($class, \Astrolab\Exceptions\AstrolabException::class))->toBeTrue();
    }
});

it('covers every code the core can emit', function () {
    $core = dirname(__DIR__, 4).'/core/src/error.rs';
    if (! is_file($core)) {
        $this->markTestSkipped('core/src/error.rs not present');
    }

    // The code table lives in `fn code()`: lines like `Self::Timeout => "timeout"`.
    preg_match('/pub fn code\(&self\).*?\n    \}\n/s', (string) file_get_contents($core), $block);
    preg_match_all('/=> "([a-z_]+)"/', $block[0] ?? '', $codes);

    expect($codes[1])->not->toBeEmpty();
    foreach ($codes[1] as $code) {
        expect(ErrorMapper::MAP)->toHaveKey($code);
    }
});
