<?php

declare(strict_types=1);

namespace Astrolab\Support;

use Astrolab\Exceptions\AnalysisUnsupported;
use Astrolab\Exceptions\ArithmeticOverflow;
use Astrolab\Exceptions\AstrolabException;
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

/**
 * Core error code -> exception class. A lookup on the stable `code`, never a search of `message`.
 * The table is `docs/api-surface.md` "Error mapping" plus the remaining codes in `core/src/error.rs`.
 */
final class ErrorMapper
{
    /** @var array<string, class-string<AstrolabException>> */
    public const MAP = [
        'spec_invalid' => InvalidSpec::class,
        'limit_exceeded' => LimitExceeded::class,
        'timeout' => QueryTimeout::class,
        'source_unknown' => UnknownSource::class,
        'path_refused' => PathRefused::class,
        'money_must_be_minor_units' => InvalidMoney::class,
        'arithmetic_overflow' => ArithmeticOverflow::class,
        'field_not_allowed' => FieldNotAllowed::class,
        'engine_unavailable' => EngineUnavailable::class,
        // Core codes the api-surface table does not list but the core emits.
        'security_not_configured' => SecurityNotConfigured::class,
        'too_busy' => TooBusy::class,
        'result_too_large' => ResultTooLarge::class,
        'protocol_version_unsupported' => ProtocolVersionUnsupported::class,
        'analysis_unsupported' => AnalysisUnsupported::class,
        'numeric_field_required' => NumericFieldRequired::class,
        'first_seen_unavailable' => FirstSeenUnavailable::class,
        'io_error' => IoError::class,
        'compaction_locked' => CompactionLocked::class,
        'manifest_corrupt' => ManifestCorrupt::class,
    ];

    /**
     * @param  array<string, mixed>  $details
     */
    public static function fromCode(string $code, string $message, array $details = []): AstrolabException
    {
        $class = self::MAP[$code] ?? EngineError::class;

        return new $class($message, $code, $details);
    }

    /**
     * Build from a decoded `error` object: `{code, message, details}`.
     *
     * @param  array<mixed>  $error
     */
    public static function fromErrorObject(array $error): AstrolabException
    {
        $code = isset($error['code']) && is_string($error['code']) ? $error['code'] : 'unknown';
        $message = isset($error['message']) && is_string($error['message']) ? $error['message'] : $code;
        $details = isset($error['details']) && is_array($error['details']) ? $error['details'] : [];

        return self::fromCode($code, $message, $details);
    }
}
