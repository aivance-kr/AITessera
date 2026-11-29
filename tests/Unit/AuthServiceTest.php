<?php

declare(strict_types=1);

namespace Tests\Unit;

use App\Domain\Affiliation;
use App\Domain\JwtAlgorithm;
use App\Domain\Request\LoginRequest;
use App\Domain\Security\LoginContext;
use App\Exception\EmailNotVerifiedException;
use App\Exception\InvalidCredentialsException;
use App\Exception\InvalidTokenException;
use App\Exception\ServerBusyException;
use App\Exception\TokenExpiredException;
use App\Repository\RefreshTokenRepositoryInterface;
use App\Repository\UserRepositoryInterface;
use App\Service\AuthService;
use App\Support\Config;
use App\Support\ConnectionInterface;
use App\Support\Jwks;
use App\Support\JwtIssuer;
use App\Support\Password\InMemoryHashSemaphore;
use App\Support\Password\PasswordHasher;
use App\Support\Queue\QueueInterface;
use DateTimeImmutable;
use Lcobucci\JWT\Configuration;
use Lcobucci\JWT\Signer\Hmac\Sha256;
use Lcobucci\JWT\Signer\Key\InMemory;
use PHPUnit\Framework\TestCase;
use Tests\Support\FixedClock;

final class AuthServiceTest extends TestCase
{
    private const string JWT_SECRET = 'test_secret_key_at_least_32_characters_long_xx';
    private const string PASSWORD = 'secret-pass-1234';

    private FixedClock $clock;
    private JwtIssuer $issuer;

    protected function setUp(): void
    {
        $this->clock = new FixedClock(new DateTimeImmutable('2026-07-05 12:00:00'));

        $config = new Config(
            appEnv: 'testing',
            appDebug: true,
            dbHost: '',
            dbPort: 3306,
            dbName: '',
            dbUser: '',
            dbPass: '',
            redisHost: '',
            redisPort: 6379,
            jwtSecret: self::JWT_SECRET,
            jwtAlgo: JwtAlgorithm::HS256,
            jwtAccessTtl: 900,
            jwtRefreshTtl: 1209600,
            emailVerifyTtl: 86400,
            appBaseUrl: 'http://localhost:9300/',
        );
        $jwtConfig = Configuration::forSymmetricSigner(new Sha256(), InMemory::plainText(self::JWT_SECRET));
        $this->issuer = new JwtIssuer($jwtConfig, $config, $this->clock, new Jwks($config));
    }

    public function testLoginIssuesTokenPairAndUpdatesLastLogin(): void
    {
        $users = $this->createMock(UserRepositoryInterface::class);
        $users->method('findActiveByEmail')->with('user@aivance.test', 'aivance')->willReturn($this->userRow());
        $users->expects(self::once())->method('updateLastLogin');

        $tokens = $this->createMock(RefreshTokenRepositoryInterface::class);
        $tokens->expects(self::once())->method('store');

        $pair = $this->service($users, $tokens)
            ->login(new LoginRequest('user@aivance.test', self::PASSWORD, Affiliation::Aivance), $this->context());

        self::assertNotSame('', $pair->accessToken);
        self::assertNotSame('', $pair->refreshToken);
        self::assertSame(900, $pair->expiresIn);
    }

    public function testLoginRehashesLegacyHashWithCurrentParameters(): void
    {
        $legacy = password_hash(self::PASSWORD, PASSWORD_ARGON2ID, ['memory_cost' => 65536, 'time_cost' => 4, 'threads' => 1]);

        $users = $this->createMock(UserRepositoryInterface::class);
        $users->method('findActiveByEmail')->willReturn($this->userRow(['password_hash' => $legacy]));
        $users->expects(self::once())
            ->method('rehashPassword')
            ->willReturnCallback(function (int $id, string $expected, string $hash) use ($legacy): bool {
                self::assertSame(42, $id);
                // 검증한 해시를 조건으로 넘겨야 동시 비밀번호 변경을 되돌리지 않는다.
                self::assertSame($legacy, $expected);
                self::assertStringStartsWith('$argon2id$v=19$m=19456,t=2,p=1$', $hash);
                self::assertTrue(password_verify(self::PASSWORD, $hash));

                return true;
            });

        $this->service($users, $this->createMock(RefreshTokenRepositoryInterface::class))
            ->login(new LoginRequest('user@aivance.test', self::PASSWORD, Affiliation::Aivance), $this->context());
    }

    public function testLoginDoesNotRehashCurrentHash(): void
    {
        $current = (new PasswordHasher(new InMemoryHashSemaphore(1)))->hash(self::PASSWORD);

        $users = $this->createMock(UserRepositoryInterface::class);
        $users->method('findActiveByEmail')->willReturn($this->userRow(['password_hash' => $current]));
        $users->expects(self::never())->method('rehashPassword');

        $this->service($users, $this->createMock(RefreshTokenRepositoryInterface::class))
            ->login(new LoginRequest('user@aivance.test', self::PASSWORD, Affiliation::Aivance), $this->context());
    }

    public function testFailedLoginDoesNotRehash(): void
    {
        $users = $this->createMock(UserRepositoryInterface::class);
        $users->method('findActiveByEmail')->willReturn($this->userRow());
        $users->expects(self::never())->method('rehashPassword');

        $this->expectException(InvalidCredentialsException::class);

        $this->service($users, $this->createMock(RefreshTokenRepositoryInterface::class))
            ->login(new LoginRequest('user@aivance.test', 'wrong-password', Affiliation::Aivance), $this->context());
    }

    public function testLoginWithWrongPasswordThrows(): void
    {
        $users = $this->createMock(UserRepositoryInterface::class);
        $users->method('findActiveByEmail')->willReturn($this->userRow());
        $tokens = $this->createMock(RefreshTokenRepositoryInterface::class);

        $this->expectException(InvalidCredentialsException::class);
        $this->service($users, $tokens)->login(new LoginRequest('user@aivance.test', 'wrong', Affiliation::Aivance), $this->context());
    }

    public function testUnknownEmailRunsHashLikeKnownEmail(): void
    {
        // 없는 이메일도 해시 검증을 거쳐야 응답 시간·503 여부로 계정 존재를 구분할 수 없다.
        $users = $this->createMock(UserRepositoryInterface::class);
        $users->method('findActiveByEmail')->willReturn(null);

        $this->expectException(ServerBusyException::class);

        $this->service($users, $this->createMock(RefreshTokenRepositoryInterface::class), null, new InMemoryHashSemaphore(0))
            ->login(new LoginRequest('nobody@aivance.test', self::PASSWORD, Affiliation::Aivance), $this->context());
    }

    public function testLoginWithUnknownEmailThrows(): void
    {
        $users = $this->createMock(UserRepositoryInterface::class);
        $users->method('findActiveByEmail')->willReturn(null);
        $tokens = $this->createMock(RefreshTokenRepositoryInterface::class);

        $this->expectException(InvalidCredentialsException::class);
        $this->service($users, $tokens)->login(new LoginRequest('nobody@aivance.test', self::PASSWORD, Affiliation::Aivance), $this->context());
    }

    public function testLoginWithUnverifiedEmailThrows(): void
    {
        $users = $this->createMock(UserRepositoryInterface::class);
        $users->method('findActiveByEmail')->willReturn($this->userRow(['email_verified_at' => null]));
        $tokens = $this->createMock(RefreshTokenRepositoryInterface::class);

        $this->expectException(EmailNotVerifiedException::class);
        $this->service($users, $tokens)->login(new LoginRequest('user@aivance.test', self::PASSWORD, Affiliation::Aivance), $this->context());
    }

    public function testLoginWithMismatchedAffiliationThrows(): void
    {
        // 이메일은 aivance 소속엔 없고 ailicet 소속에만 있는 상황 — findActiveByEmail이 조회한
        // affiliation 인자에 대해 null을 반환하도록 스텁.
        $users = $this->createMock(UserRepositoryInterface::class);
        $users->method('findActiveByEmail')->with('user@aivance.test', 'ailicet')->willReturn(null);
        $tokens = $this->createMock(RefreshTokenRepositoryInterface::class);

        $this->expectException(InvalidCredentialsException::class);
        $this->service($users, $tokens)->login(new LoginRequest('user@aivance.test', self::PASSWORD, Affiliation::Ailicet), $this->context());
    }

    public function testLoginPushesSuccessEventToQueue(): void
    {
        $users = $this->createMock(UserRepositoryInterface::class);
        $users->method('findActiveByEmail')->willReturn($this->userRow());
        $tokens = $this->createMock(RefreshTokenRepositoryInterface::class);

        $queue = $this->createMock(QueueInterface::class);
        $queue->expects(self::once())->method('push')->with(
            AuthService::LOGIN_EVENT_QUEUE,
            self::callback(static function (array $payload): bool {
                // 민감정보(비밀번호·토큰)는 절대 담기지 않아야 한다
                return $payload['email'] === 'user@aivance.test'
                    && $payload['ip'] === '203.0.113.7'
                    && $payload['success'] === true
                    && !isset($payload['password'])
                    && !isset($payload['access_token']);
            }),
        );

        $this->service($users, $tokens, $queue)
            ->login(new LoginRequest('user@aivance.test', self::PASSWORD, Affiliation::Aivance), $this->context());
    }

    public function testLoginPushesFailureEventToQueue(): void
    {
        $users = $this->createMock(UserRepositoryInterface::class);
        $users->method('findActiveByEmail')->willReturn($this->userRow());
        $tokens = $this->createMock(RefreshTokenRepositoryInterface::class);

        $queue = $this->createMock(QueueInterface::class);
        $queue->expects(self::once())->method('push')->with(
            AuthService::LOGIN_EVENT_QUEUE,
            self::callback(static fn (array $payload): bool => $payload['success'] === false),
        );

        try {
            $this->service($users, $tokens, $queue)
                ->login(new LoginRequest('user@aivance.test', 'wrong', Affiliation::Aivance), $this->context());
            self::fail('실패한 로그인은 예외를 던져야 한다');
        } catch (InvalidCredentialsException) {
            // 기대된 예외 — 이벤트 push 검증은 위 expects() 로 수행
        }
    }

    public function testRefreshRotatesTokens(): void
    {
        $plain = 'refresh-plaintext-value';
        $tokenRow = [
            'id' => 7,
            'user_id' => 42,
            'expires_at' => '2026-07-19 12:00:00',
            'revoked_at' => null,
        ];

        $tokens = $this->createMock(RefreshTokenRepositoryInterface::class);
        $tokens->method('findByHash')->with($this->issuer->hashRefreshToken($plain))->willReturn($tokenRow);
        $tokens->method('lockByHash')->with($this->issuer->hashRefreshToken($plain))->willReturn($tokenRow);
        $tokens->expects(self::once())->method('revoke')->with(7);
        $tokens->expects(self::once())->method('store');

        $users = $this->createMock(UserRepositoryInterface::class);
        $users->method('lockById')->with(42)->willReturn($this->userRow());

        $pair = $this->service($users, $tokens)->refresh($plain);

        self::assertNotSame('', $pair->accessToken);
        self::assertNotSame('', $pair->refreshToken);
    }

    public function testRefreshWithRevokedTokenRevokesAllAndThrows(): void
    {
        $plain = 'reused-token';
        $tokenRow = [
            'id' => 7,
            'user_id' => 42,
            'expires_at' => '2026-07-19 12:00:00',
            'revoked_at' => '2026-07-04 00:00:00',
        ];

        $tokens = $this->createMock(RefreshTokenRepositoryInterface::class);
        $tokens->method('findByHash')->willReturn($tokenRow);
        $tokens->method('lockByHash')->willReturn($tokenRow);
        $tokens->expects(self::once())->method('revokeAllForUser')->with(42);

        $users = $this->createMock(UserRepositoryInterface::class);

        $this->expectException(InvalidTokenException::class);
        $this->service($users, $tokens)->refresh($plain);
    }

    public function testRefreshForInactiveUserRevokesAllAndThrows(): void
    {
        $tokenRow = [
            'id' => 7,
            'user_id' => 42,
            'expires_at' => '2026-07-19 12:00:00',
            'revoked_at' => null,
        ];

        $tokens = $this->createMock(RefreshTokenRepositoryInterface::class);
        $tokens->method('findByHash')->willReturn($tokenRow);
        $tokens->method('lockByHash')->willReturn($tokenRow);
        $tokens->expects(self::once())->method('revokeAllForUser')->with(42);
        $tokens->expects(self::never())->method('store');

        $users = $this->createMock(UserRepositoryInterface::class);
        $users->method('lockById')->willReturn($this->userRow(['is_active' => 0]));

        $this->expectException(InvalidTokenException::class);
        $this->service($users, $tokens)->refresh('suspended-user-token');
    }

    public function testRefreshRechecksTokenUnderLockAndDoesNotIssueWhenRevokedConcurrently(): void
    {
        $active = ['id' => 7, 'user_id' => 42, 'expires_at' => '2026-07-19 12:00:00', 'revoked_at' => null];
        // 잠금 전 조회 이후, 다른 트랜잭션(비활성화·비밀번호 변경 등)이 먼저 폐기를 커밋한 상황
        $revoked = [...$active, 'revoked_at' => '2026-07-05 11:59:59'];

        $tokens = $this->createMock(RefreshTokenRepositoryInterface::class);
        $tokens->method('findByHash')->willReturn($active);
        $tokens->method('lockByHash')->willReturn($revoked);
        $tokens->expects(self::never())->method('store');
        $tokens->expects(self::never())->method('revoke');

        $users = $this->createMock(UserRepositoryInterface::class);
        $users->expects(self::once())->method('lockById')->with(42)->willReturn($this->userRow());

        $this->expectException(InvalidTokenException::class);
        $this->service($users, $tokens)->refresh('raced-token');
    }

    public function testRefreshWithExpiredTokenThrows(): void
    {
        $tokenRow = [
            'id' => 7,
            'user_id' => 42,
            'expires_at' => '2026-07-01 12:00:00', // 고정 시각(07-05) 이전
            'revoked_at' => null,
        ];

        $tokens = $this->createMock(RefreshTokenRepositoryInterface::class);
        $tokens->method('findByHash')->willReturn($tokenRow);
        $tokens->method('lockByHash')->willReturn($tokenRow);

        $users = $this->createMock(UserRepositoryInterface::class);

        $this->expectException(TokenExpiredException::class);
        $this->service($users, $tokens)->refresh('expired-token');
    }

    public function testRefreshWithUnknownTokenThrows(): void
    {
        $tokens = $this->createMock(RefreshTokenRepositoryInterface::class);
        $tokens->method('findByHash')->willReturn(null);

        $users = $this->createMock(UserRepositoryInterface::class);

        $this->expectException(InvalidTokenException::class);
        $this->service($users, $tokens)->refresh('unknown-token');
    }

    public function testLogoutRevokesActiveToken(): void
    {
        $tokenRow = [
            'id' => 7,
            'user_id' => 42,
            'expires_at' => '2026-07-19 12:00:00',
            'revoked_at' => null,
        ];

        $tokens = $this->createMock(RefreshTokenRepositoryInterface::class);
        $tokens->method('findByHash')->willReturn($tokenRow);
        $tokens->method('lockByHash')->willReturn($tokenRow);
        $tokens->expects(self::once())->method('revoke')->with(7);

        $users = $this->createMock(UserRepositoryInterface::class);

        $this->service($users, $tokens)->logout('some-token');
    }

    private function service(
        UserRepositoryInterface $users,
        RefreshTokenRepositoryInterface $tokens,
        ?QueueInterface $queue = null,
        ?InMemoryHashSemaphore $semaphore = null,
    ): AuthService {
        $db = $this->createMock(ConnectionInterface::class);
        $db->method('transaction')->willReturnCallback(static fn (callable $work): mixed => $work());

        return new AuthService(
            $users,
            $tokens,
            $this->issuer,
            $this->clock,
            $db,
            $queue ?? $this->createMock(QueueInterface::class),
            new PasswordHasher($semaphore ?? new InMemoryHashSemaphore(1)),
        );
    }

    private function context(): LoginContext
    {
        return new LoginContext('203.0.113.7', 'TestAgent/1.0');
    }

    /**
     * @param array<string, mixed> $overrides
     *
     * @return array<string, mixed>
     */
    private function userRow(array $overrides = []): array
    {
        return array_merge([
            'id' => 42,
            'email' => 'user@aivance.test',
            'password_hash' => password_hash(self::PASSWORD, PASSWORD_BCRYPT),
            'affiliation' => 'aivance',
            'role' => 3,
            'is_active' => 1,
            'email_verified_at' => '2026-07-01 00:00:00',
        ], $overrides);
    }
}
