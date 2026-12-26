// A ready passphrase for a new Home: five words, drawn by the browser's own
// random source from the 2048 short words below. Each word stands for 11 bits,
// so the five stand for 55, and Home's own slow key step comes on top. It is
// made in this page and shown only here. Nothing keeps it or sends it before
// the owner says yes.
const WORDS = `
abbey acacia acorn acre actor adapt adobe adult afar agate agent agile agree aim air airy aisle alarm album alcove alder alert alive alley allow
almond aloe alone alpine alps amber amble ample amuse anchor angle animal anise ankle annex annual answer antler anvil apex apple apply april apron
arbor arch arctic area arena argue arise arm aroma array arrive arrow art artist ash asleep aspen atlas atom attic audio august aunt author autumn
avenue avid awake award awning axis axle azalea azure baby bacon badge badger bag bagel bake baker ball ballad balm balmy balsa bamboo banana band
bandit banjo bank banner bar barge bark barley barn baron barrel basil basin basket bat batch bath baton batter bay bayou bazaar beach beacon bead
beagle beak beam bean bear beard beaver bed bee beech beef beet beetle belief bell bellow belt bench bend berry big bike bill bingo birch bird bison
bit bite black blade blank blast blaze blend bless blimp blink bliss block bloom blouse blue bluff blunt board boast boat bobbin bobcat bold bolt bond
bone bonnet bonsai bonus book boost boot booth borrow boss bottle bottom bounce bow bowl box boxer boy brace braid brain branch brand brass brave
bread break breeze brew briar brick bridge brief bright brim bring brisk bronco bronze brook broom broth brown brush bubble bucket buckle bud buddy
budget buffet bugle build bulb bundle bunk bunny buoy burger burrow burst bus bush busy butter button buy buzz cab cabin cable cactus caddie cadet
cafe cage cake calf call calm camel camera camp campus canal canary candle candy cane canine canoe canopy canter canvas canyon cape caper car carafe
card cargo carol carp carpet carry cart carton carve cashew cask castle casual cat catch cater cattle cave cavern cedar celery cellar cello cement
census center cereal chain chair chalet chalk chance change chapel charm chart chase cheap check cheek cheer cheese chef cherry chess chest chew chick
child chili chime chin chip chisel choice choir choose chorus chose chrome chunk cider cinema cipher circle circus citrus city civic clam clap claret
class clay clean clear clever cliff climb cling clip cloak clock close cloth cloud clove clover club coach coal coast coat cobalt cobble cobra cocoa
code coffee coil coin cold collar collie color colt comb come comedy comet comfy comic conch condor cone copper copse copy coral cord core corgi cork
corn corner cornet cosmic cost cosy cotton couch cougar count county couple cousin cove cover cow coyote cozy crab cradle craft crane crate crater
crayon cream create creek crest crew crisp crocus crop cross crowd crown crumb crust cube cuckoo cup curl curry cursor curve custom cute cycle cymbal
dahlia daily dairy daisy damson dance dancer dapper dapple daring dark dart dash data date dawn day dazzle debate debut decade decent deck decor deer
delta denim dense dental depot desert design desk detail detour device dew dial diary dice diesel diet dig digit dime diner dingo dinner direct dish
disk dive diver divide dock doctor dodge dog doll dollar domain dome domino donate donkey donor door dorm dose dot double dough dove dozen draft
dragon drama draw dream dress drift drill drink drive drop drum dry duck duet dune dust duty dwell dynamo eager eagle ear early earn earth easel east
easy eat eaves echo eclair edge edit eel egg eight elbow elf elk elm embark ember emblem emerge emu enamel encore energy engine enjoy enough enter
entry envoy escape essay estate event exam excel exhale exit exotic export eye fable fabric face fade fair fairy faith falcon fall family famous fan
fancy far farm farmer fast father faucet fauna favor fawn feast fedora feed feel fellow felt fence fender fennel fern ferret ferry fest fetch fever
fiber fiddle field fierce fiesta fifty fig figure file fill film filter final finch fine finger finish fir fire firm fish fit five fix fjord flag
flagon flair flame flap flare flash flask flat flavor flax fleck fleet flex flight fling flint flip float flock floor flora floral floss flow fluent
fluffy fluid flute fly foam focus fog foil fold folder folio folk follow fond font food foot forage forest forge fork forum fossil fox frame fresco
fresh friday friend frill fringe frog frond front frost froth fruit fudge fuel full fun fund funnel funny fur furrow future fuzzy gable gadget gala
galaxy gale gallon gallop game gander gap garage garden garlic garnet garter gas gate gather gauge gazebo gear gecko gem genius gentle gerbil geyser
giant gift giggle ginger girl glad glade glance glass gleam glen glide glider globe glory glossy glove glow glue gnome goal goat goblet gold golden
golf good goose gopher gorge gourd grab grace grain grand grant grape graph grass gravel gravy great green greet grid grill grin grip groove grotto
ground group grove grow growth guard guess guest guide guitar gulf gull gum guppy gust gym gypsum habit hail half hall halo ham hamlet hammer hamper
hand handle handy happy harbor hardy harp hat hatch haven havoc hawk hay hazel head health heart hearth heat heath heavy hedge heel helium hello
helmet help hen herb herd hermit hero heron high hike hill hinge hint hippo hire hobby hockey hold hollow holly home honey honor hood hoof hook hoop
hop hope horn hornet horse hose host hotel hour house hover huddle hue hug huge hull human humble hummus humor hunt hurdle hurry husk husky hut hybrid
ice icebox icicle icon idea ideal idle igloo image impact import inch index indigo indoor infant ink inlet inn inner inside invent invite iris iron
island item ivory ivy jackal jacket jade jaguar jam jar jasper jaunt jay jazz jeans jelly jersey jet jetty jewel jigsaw jingle job jockey jog join
joke jolly joy joyful judge juggle juice juicy july jumbo jump june jungle junior jury kale kayak kebab keen kelp kennel kernel kettle key kick kidney
kiln kilt kimono king kiosk kipper kit kite kitten kiwi knee knife knit know koala lace ladder lady lagoon lake lamb lamp lance land lane lap laptop
larch large lark laser lasso latch lather latte laugh laurel lava lavish lawn layer lazy lead leader leaf league lean learn lease ledge left leg
legacy legal legend legume lemon lend length lens lentil lesson letter level lever lichen lid life lift light lilac lily limb lime line linen lion lip
liquid listen live lively lizard llama load loaf loan lobby local lock locket lodge loft log logic lone look loom loop lotion lotus loud lounge love
lovely low loyal lucky lumber lunar lunch lung lupine lush luxury lynx lyric macaw magic magma magnet magpie mallet mallow malt mammal mango manor
mantle map maple marble march margin marina mark market marmot maroon marsh marvel mask mason mast master match math meadow meal medal medley mellow
melody melon melt memo memory mentor menu mercy merge merit merry mesh metal meteor meter method metro middle mighty mild mile milk mill mimic mind
mine miner mingle mini minnow mint minute mirror mist mitten mix mobile model modern modest mohair moist mole moment monday money monkey month mood
moon moose moral mosaic moss motel moth mother motion motor mound mount mouse mousse mouth movie mow mud muffin mug mule multi mural muscle museum
music muslin mute myth nail name nap napkin narrow nation native nature navy neat neck nectar needle neon nephew nerve nest net newt nice nickel niece
nimble nine noble nod noise nomad noodle noon north nose notch note notice nougat novel nudge number nurse nutmeg nylon oak oasis oat oath oblong oboe
ocean ochre octave office oil olive omega omelet onion onward onyx opal open opera optic option oracle orange orbit orchid order organ origin oriole
osprey otter outfit oval oven owl owner oxygen oyster pack paddle paella page paint palace palm panda panel pantry papaya paper parade parcel park
parka parlor parrot pasta paste pastel pastry patch path patio patrol pause pave paw peace peach peak peanut pear pearl pebble pecan pedal pen pencil
pepper perch petal pewter phase phone photo piano pick pickle picnic pie pier pigeon piglet pillar pillow pilot pin pinch pine pink pint pipe pirate
pitch pixel pizza place plaid plan planet plank plant plate play player plaza pledge plenty plow plug plume plump plus pocket pod poem poet polar pole
polish polite pollen polo pond pony pool poplar poppy porch port portal poster potato pouch pound powder power praise press price pride prime print
prism prize profit prompt proof proud prune public pueblo puffin pulp pulse puma pump pupil puppet puppy pure purple purse puzzle python quail quaint
quake quart quartz queen quest quiche quick quiet quill quilt quince quirk quiver quiz quote rabbit race radar radio radish raft rail rain raisin rake
rally ramp ranch random range ranger rapid rare rattle raven ravine ray reach ready real recipe record reed reef region relax relay relish remedy
remote renew repair repeat reply report rescue rest result return reveal reward rhino rhyme rhythm ribbon rice rich ride ridge right ring ripple rise
rival river road roast robe robin robot rock rocket rodeo roll roof room root rope rose rosy rotate round route rowan royal rubber ruby rudder rug
rugby rule ruler rumble run runway rural rush russet rustic saddle safari safe sage sail sailor saint salad salmon salon salsa salt salute sample sand
sandal sandy satin sauce saucer sauna save savory scale scarf scene scenic scent school scone scoop score scout screen script scroll scrub sculpt sea
seal search season seat secret seed seek send senior sequel serene series serve sesame seven shade shadow shaft shake shanty shape share shark shawl
shed sheep sheet shelf shell shield shift shine ship shirt shoe shop shore short shovel shower shrimp shrub shy siesta sight sign signal silent silk
silo silver simple sing single siren sister six sixty size skate sketch ski skiff skill skin skip skirt sky slate sled sleek sleep sleeve sleigh slice
slide slim sling slope slow small smart smile smith smoke smooth snack snail snake snap sneeze snow snowy soap soccer social sock soda sofa soft soil
solar solid solo solve sonar song sonnet soon sorbet sorrel sort soul sound soup source south space spare spark speak speech speed spell sphere spice
spider spin spiral spirit splash spoke sponge spoon sport spot spray spread spring sprout spruce square squash squid stable stack staff stage stair
stamp stand star start state statue stay steady steak steam steel steep stem step stereo stew stick stitch stock stone stool stop storm story stove
straw stream street stride string stripe strong studio study stump sturdy style subway sugar suit summer summit sun sunday sunny sunset super supper
supply surf swamp swan sweet swift swim swing switch symbol syrup system table tablet tackle taco tail tailor talent talk tall tamale tango tank tape
target tarot tart task taste tavern taxi tea teach team teapot temple tempo ten tender tennis tent tepee test text thank third thirty thorn thread
three thrive throne thumb thyme ticket tidal tide tidy tiger tile tilt timber tin tiny tip title toast today toffee toga token tomato tone tongue tool
tooth top topaz topic torch total toucan touch tour towel tower town toy track trade trail train trait travel tray treat tree trek tribe trick trio
trip trophy tropic trot trout truck true trunk trust truth tuba tube tulip tuna tundra tune tunic tunnel turban turkey turn turnip turtle tutor tuxedo
tweed twelve twenty twig twin twirl twist ultra uncle unfold union unique unit unite unity unlock upbeat update uphill uplift uproar urban urchin
useful usher vacant valid valley valve van vapor varied vase vast vault velvet vendor verb verse vessel vest viable video view villa vine vinyl viola
violet violin virtue visa vision visit visor vista vital vivid vocal voice volley volume voyage wafer waffle wage wagon wake walk wall wallet walnut
walrus waltz wander warm wash watch water wave wax wealth weave web well west whale wheat wheel whisk white wicker wide width wild willow win wind
window wing winner winter wire wisdom wise witty wolf wombat wonder wood wool world worthy woven wrap wren wrist yacht yak yard yarn year yeast yellow
yodel yoga yogurt yonder young youth zebra zenith zephyr zero zest zigzag zinc zipper zodiac zone zoo zoom
`.trim().split(/\s+/);

export function readyPassphrase() {
  // 2048 is a power of two, so the rest of a division favours no word.
  return Array.from(crypto.getRandomValues(new Uint16Array(5)), (number) => WORDS[number % WORDS.length]).join("-");
}
